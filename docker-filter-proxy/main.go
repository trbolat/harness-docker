package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"mime"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"path"
	"strings"
	"time"
)

// maxCreateBodyBytes caps the body size for /containers/create. Legitimate
// requests are well under this; the cap prevents an attacker from streaming
// a body so large that we either OOM or skip parsing.
const maxCreateBodyBytes = 1 << 20 // 1 MiB

const (
	namespaceJoinLabel   = "harness-docker.namespace-join"
	namespaceJoinRefused = "refused"
)

// inspectTimeout bounds the container-inspect lookup that checks namespace
// sharing so a slow or unresponsive upstream cannot stall a create.
const inspectTimeout = 5 * time.Second

type Mount struct {
	Type   string `json:"Type"`
	Source string `json:"Source"`
	Target string `json:"Target"`
}

type HostConfig struct {
	Privileged        bool     `json:"Privileged"`
	PidMode           string   `json:"PidMode"`
	NetworkMode       string   `json:"NetworkMode"`
	UsernsMode        string   `json:"UsernsMode"`
	IpcMode           string   `json:"IpcMode"`
	CgroupnsMode      string   `json:"CgroupnsMode"`
	UTSMode           string   `json:"UTSMode"`
	CapAdd            []string `json:"CapAdd"`
	SecurityOpt       []string `json:"SecurityOpt"`
	Devices           []any    `json:"Devices"`
	DeviceCgroupRules []string `json:"DeviceCgroupRules"`
	DeviceRequests    []any    `json:"DeviceRequests"`
	MaskedPaths       []string `json:"MaskedPaths"`
	ReadonlyPaths     []string `json:"ReadonlyPaths"`
	Binds             []string `json:"Binds,omitempty"`
	Mounts            []Mount  `json:"Mounts,omitempty"`
}

type ContainerCreateRequest struct {
	HostConfig HostConfig `json:"HostConfig"`
}

// allowedCaps is an allowlist: Docker's default capabilities plus IPC_LOCK
// and SYS_NICE. Anything else weakens the sandbox containment.
var allowedCaps = map[string]bool{
	"AUDIT_WRITE": true, "CHOWN": true, "DAC_OVERRIDE": true, "FOWNER": true,
	"FSETID": true, "KILL": true, "MKNOD": true, "NET_BIND_SERVICE": true,
	"NET_RAW": true, "SETFCAP": true, "SETGID": true, "SETPCAP": true,
	"SETUID": true, "SYS_CHROOT": true, "IPC_LOCK": true, "SYS_NICE": true,
}

// allowedSecurityOpts are the only security options that pass. Inline seccomp
// profiles are refused rather than validated because a profile with a deny
// default action can still allow every syscall by name.
var allowedSecurityOpts = map[string]bool{
	"no-new-privileges": true, "no-new-privileges=true": true, "no-new-privileges:true": true,
}

func normalizeCapability(cap string) string {
	return strings.TrimPrefix(strings.ToUpper(cap), "CAP_")
}

func checkHostConfig(hc HostConfig) string {
	if hc.Privileged {
		return "privileged containers are not allowed"
	}
	if hc.PidMode == "host" {
		return "host PID mode is not allowed"
	}
	if hc.NetworkMode == "host" {
		return "host network mode is not allowed"
	}
	for _, cap := range hc.CapAdd {
		if !allowedCaps[normalizeCapability(cap)] {
			return fmt.Sprintf("capability %s is not allowed", cap)
		}
	}
	if hc.UsernsMode == "host" {
		return "host user namespace mode is not allowed"
	}
	if hc.IpcMode == "host" {
		return "host IPC mode is not allowed"
	}
	if hc.CgroupnsMode == "host" {
		return "host cgroup namespace mode is not allowed"
	}
	if hc.UTSMode == "host" {
		return "host UTS namespace mode is not allowed"
	}
	for _, opt := range hc.SecurityOpt {
		if !allowedSecurityOpts[opt] {
			return fmt.Sprintf("security option %q is not allowed", opt)
		}
	}
	// Any non-nil list replaces the daemon's default set rather than adding to
	// it, so an empty list unmasks /proc just as a shortened one does.
	if hc.MaskedPaths != nil {
		return "custom masked paths are not allowed"
	}
	if hc.ReadonlyPaths != nil {
		return "custom read-only paths are not allowed"
	}
	if len(hc.Devices) > 0 {
		return "device mappings are not allowed"
	}
	if len(hc.DeviceCgroupRules) > 0 {
		return "device cgroup rules are not allowed"
	}
	if len(hc.DeviceRequests) > 0 {
		return "device requests are not allowed"
	}
	return ""
}

type containerInspect struct {
	Config struct {
		Labels map[string]string `json:"Labels"`
	} `json:"Config"`
}

// checkNamespaceJoin refuses a create that would share the network, PID or
// IPC namespace of a harness proxy container. The proxies are marked with a
// label so every generation's proxies are covered regardless of names. A
// failed or unreadable inspect fails closed.
func checkNamespaceJoin(hc HostConfig, upstream *url.URL, client *http.Client) string {
	for _, mode := range []string{hc.NetworkMode, hc.PidMode, hc.IpcMode} {
		target, joins := strings.CutPrefix(mode, "container:")
		if !joins {
			continue
		}
		if reason := inspectNamespaceJoin(target, upstream, client); reason != "" {
			return reason
		}
	}
	return ""
}

func inspectNamespaceJoin(target string, upstream *url.URL, client *http.Client) string {
	inspectURL := strings.TrimSuffix(upstream.String(), "/") + "/containers/" + url.PathEscape(target) + "/json"
	resp, err := client.Get(inspectURL)
	if err != nil {
		return fmt.Sprintf("cannot inspect container %s for namespace sharing: %v", target, err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return fmt.Sprintf("cannot inspect container %s for namespace sharing: status %d", target, resp.StatusCode)
	}
	var inspected containerInspect
	if err := json.NewDecoder(io.LimitReader(resp.Body, maxCreateBodyBytes)).Decode(&inspected); err != nil {
		return fmt.Sprintf("cannot inspect container %s for namespace sharing: %v", target, err)
	}
	if inspected.Config.Labels[namespaceJoinLabel] == namespaceJoinRefused {
		return fmt.Sprintf("joining the namespaces of the harness proxy container %s is not allowed", target)
	}
	return ""
}

// parseBindAllowlist splits the comma-separated bind-source allowlist and
// cleans each entry. An empty value yields no entries, which disables the
// check, matching the socket proxy.
func parseBindAllowlist(value string) []string {
	if strings.TrimSpace(value) == "" {
		return nil
	}
	var allowed []string
	for _, entry := range strings.Split(value, ",") {
		entry = strings.TrimSpace(entry)
		if entry == "" {
			continue
		}
		allowed = append(allowed, path.Clean(entry))
	}
	return allowed
}

// bindSourceAllowed reports whether a bind source is allowed: its cleaned
// path equals an allowed entry or lies under one at a path boundary, so
// /foo/barbaz does not pass for /foo/bar.
func bindSourceAllowed(source string, allowed []string) bool {
	clean := path.Clean(source)
	for _, entry := range allowed {
		// Trim the trailing slash before building the prefix so the root
		// entry "/" becomes "/" instead of "//", matching every absolute
		// source under it.
		if clean == entry || strings.HasPrefix(clean, strings.TrimSuffix(entry, "/")+"/") {
			return true
		}
	}
	return false
}

// checkBindMountSources returns the first bind source outside the allowlist.
// Only absolute-path bind mounts are checked: in Binds, an entry whose source
// is not an absolute path is a named volume, and a Mounts entry is checked
// only when its type is bind and its source is a host path. An empty
// allowlist disables the check, matching the socket proxy. This mirrors the
// socket proxy's rule so the proxy never refuses a create the socket proxy
// would allow; the socket proxy stays authoritative.
func checkBindMountSources(hc HostConfig, allowed []string) string {
	if len(allowed) == 0 {
		return ""
	}
	for _, bind := range hc.Binds {
		source, _, found := strings.Cut(bind, ":")
		// An entry without a colon is an anonymous volume, not a host bind.
		if !found || !strings.HasPrefix(source, "/") {
			continue
		}
		if !bindSourceAllowed(source, allowed) {
			return source
		}
	}
	for _, mount := range hc.Mounts {
		if mount.Type != "bind" || !strings.HasPrefix(mount.Source, "/") {
			continue
		}
		if !bindSourceAllowed(mount.Source, allowed) {
			return mount.Source
		}
	}
	return ""
}

// isDockerSocket returns true if the path looks like a Docker daemon socket.
func isDockerSocket(path string) bool {
	return path == "/var/run/docker.sock" ||
		path == "/run/docker.sock" ||
		strings.HasSuffix(path, "/docker.sock")
}

// stripDockerSocketMounts removes Docker socket bind mounts from the request
// body and returns the (possibly modified) body. In a TCP-only Docker setup
// (DOCKER_HOST=tcp://...), containers should use TCP, not the socket. Mounts
// that reference the socket would be rejected by the socket-proxy allowlist
// anyway, so stripping them here gives a cleaner experience.
func stripDockerSocketMounts(body []byte) ([]byte, bool) {
	var raw map[string]json.RawMessage
	if err := json.Unmarshal(body, &raw); err != nil {
		return body, false
	}

	hcRaw, ok := raw["HostConfig"]
	if !ok {
		return body, false
	}

	var hc map[string]json.RawMessage
	if err := json.Unmarshal(hcRaw, &hc); err != nil {
		return body, false
	}

	modified := false

	// Strip from Binds (string format: "/host/path:/container/path[:opts]")
	if bindsRaw, ok := hc["Binds"]; ok {
		var binds []string
		if err := json.Unmarshal(bindsRaw, &binds); err == nil {
			var filtered []string
			for _, b := range binds {
				src := strings.SplitN(b, ":", 2)[0]
				if isDockerSocket(src) {
					log.Printf("stripped docker socket bind mount: %s", b)
					modified = true
					continue
				}
				filtered = append(filtered, b)
			}
			if modified {
				if data, err := json.Marshal(filtered); err == nil {
					hc["Binds"] = data
				}
			}
		}
	}

	// Strip from Mounts (structured format)
	if mountsRaw, ok := hc["Mounts"]; ok {
		var mounts []Mount
		if err := json.Unmarshal(mountsRaw, &mounts); err == nil {
			var filtered []Mount
			for _, m := range mounts {
				if (m.Type == "bind" || m.Type == "") && isDockerSocket(m.Source) {
					log.Printf("stripped docker socket mount: %s -> %s", m.Source, m.Target)
					modified = true
					continue
				}
				filtered = append(filtered, m)
			}
			if modified || len(filtered) != len(mounts) {
				if data, err := json.Marshal(filtered); err == nil {
					hc["Mounts"] = data
				}
			}
		}
	}

	if !modified {
		return body, false
	}

	// Re-serialize HostConfig back into the request
	if hcData, err := json.Marshal(hc); err == nil {
		raw["HostConfig"] = hcData
	}
	if newBody, err := json.Marshal(raw); err == nil {
		return newBody, true
	}
	return body, false
}

func isContainerCreate(path string) bool {
	p := strings.SplitN(path, "?", 2)[0]
	return strings.HasSuffix(p, "/containers/create")
}

func isNetworkMutation(path string) bool {
	p := strings.SplitN(path, "?", 2)[0]
	return strings.HasSuffix(p, "/connect") || strings.HasSuffix(p, "/disconnect")
}

func newProxyHandler(target *url.URL, allowedBinds []string) http.Handler {
	proxy := httputil.NewSingleHostReverseProxy(target)
	inspectClient := &http.Client{Timeout: inspectTimeout}
	mux := http.NewServeMux()
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		// ServeMux redirects most dot/double-slash paths, but an encoded slash
		// can reach the handler decoded (for example /%2Fbuild becomes
		// //build) and then be normalized differently by the reverse proxy.
		// Reject every non-canonical form before route classification.
		if clean := path.Clean(r.URL.Path); clean != r.URL.Path {
			log.Printf("BLOCKED non-canonical path: %s", r.URL.EscapedPath())
			http.Error(w, "Forbidden: non-canonical API paths are not allowed", http.StatusForbidden)
			return
		}
		if r.Method == "POST" && isNetworkMutation(r.URL.Path) {
			log.Printf("BLOCKED network connect/disconnect: %s", r.URL.Path)
			http.Error(w, "Forbidden: network connect/disconnect is not allowed", http.StatusForbidden)
			return
		}
		if r.Method == "POST" && isContainerCreate(r.URL.Path) {
			// Require an inspectable body: identity-encoded application/json,
			// bounded in size. Any deviation fails closed — otherwise an
			// alternative encoding or oversized body could skip the
			// HostConfig check and be forwarded verbatim to Docker.
			if enc := r.Header.Get("Content-Encoding"); enc != "" && !strings.EqualFold(enc, "identity") {
				log.Printf("BLOCKED container create: unsupported Content-Encoding %q", enc)
				http.Error(w, "Bad Request: Content-Encoding must be identity", http.StatusBadRequest)
				return
			}
			if ct := r.Header.Get("Content-Type"); ct != "" {
				mt, _, err := mime.ParseMediaType(ct)
				if err != nil || !strings.EqualFold(mt, "application/json") {
					log.Printf("BLOCKED container create: unsupported Content-Type %q", ct)
					http.Error(w, "Bad Request: Content-Type must be application/json", http.StatusBadRequest)
					return
				}
			}

			limited := http.MaxBytesReader(w, r.Body, maxCreateBodyBytes)
			body, err := io.ReadAll(limited)
			r.Body.Close()
			if err != nil {
				log.Printf("BLOCKED container create: body read error: %v", err)
				http.Error(w, "Bad Request: body too large or unreadable", http.StatusBadRequest)
				return
			}

			// Strip Docker socket mounts first — in TCP-only setups these
			// would be rejected by the socket-proxy allowlist anyway. Strip
			// before the checks so a stripped socket mount is never reported
			// as a refused bind source: it does not reach the socket proxy.
			body, _ = stripDockerSocketMounts(body)

			var req ContainerCreateRequest
			if err := json.Unmarshal(body, &req); err != nil {
				log.Printf("BLOCKED container create: malformed JSON: %v", err)
				http.Error(w, "Bad Request: malformed JSON body", http.StatusBadRequest)
				return
			}
			if reason := checkHostConfig(req.HostConfig); reason != "" {
				log.Printf("BLOCKED container create: %s", reason)
				http.Error(w, fmt.Sprintf("Forbidden: %s", reason), http.StatusForbidden)
				return
			}
			if reason := checkNamespaceJoin(req.HostConfig, target, inspectClient); reason != "" {
				log.Printf("BLOCKED container create: %s", reason)
				http.Error(w, fmt.Sprintf("Forbidden: %s", reason), http.StatusForbidden)
				return
			}
			// Name the bind source the socket proxy would refuse with a bare
			// Forbidden, so the caller sees the reason. The socket proxy
			// stays authoritative.
			if source := checkBindMountSources(req.HostConfig, allowedBinds); source != "" {
				reason := fmt.Sprintf("bind mount source not allowed: %s (not under ALLOWED_BIND_MOUNTS)", source)
				log.Printf("BLOCKED container create: %s", reason)
				http.Error(w, fmt.Sprintf("Forbidden: %s", reason), http.StatusForbidden)
				return
			}

			r.Body = io.NopCloser(bytes.NewReader(body))
			r.ContentLength = int64(len(body))
		}
		proxy.ServeHTTP(w, r)
	})
	return mux
}

func main() {
	upstream := os.Getenv("DOCKER_FILTER_UPSTREAM")
	if upstream == "" {
		log.Fatal("DOCKER_FILTER_UPSTREAM not set")
	}
	listen := os.Getenv("DOCKER_FILTER_LISTEN")
	if listen == "" {
		listen = "0.0.0.0:2375"
	}

	target, err := url.Parse(upstream)
	if err != nil {
		log.Fatalf("invalid upstream URL: %v", err)
	}
	allowedBinds := parseBindAllowlist(os.Getenv("DOCKER_FILTER_ALLOWED_BIND_MOUNTS"))

	log.Printf("docker-filter-proxy listening on %s, upstream %s, %d allowed bind sources", listen, upstream, len(allowedBinds))
	if err := http.ListenAndServe(listen, newProxyHandler(target, allowedBinds)); err != nil {
		log.Fatal(err)
	}
}
