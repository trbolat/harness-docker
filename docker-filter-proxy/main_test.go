package main

import (
	"bytes"
	"compress/gzip"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"testing"
)

type capturedRequest struct {
	method  string
	path    string
	body    []byte
	headers http.Header
}

func newCapturedUpstream(captured *capturedRequest) *httptest.Server {
	return httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		captured.method = r.Method
		captured.path = r.URL.Path
		captured.body = body
		captured.headers = r.Header.Clone()
		w.WriteHeader(http.StatusOK)
	}))
}

func TestNonCanonicalBuildPathsNeverReachUpstream(t *testing.T) {
	tests := []string{
		"//build?t=example-app%3Atest&version=1",
		"/v1.54//build?t=example-app%3Atest&version=1",
		"/./build?t=example-app%3Atest&version=1",
		"/%2Fbuild?t=example-app%3Atest&version=1",
	}

	for _, target := range tests {
		t.Run(target, func(t *testing.T) {
			var captured capturedRequest
			upstream := newCapturedUpstream(&captured)
			defer upstream.Close()

			proxy := httptest.NewServer(newTestHandler(t, upstream.URL))
			defer proxy.Close()
			client := &http.Client{
				CheckRedirect: func(_ *http.Request, _ []*http.Request) error {
					return http.ErrUseLastResponse
				},
			}
			req, err := http.NewRequest(http.MethodPost, proxy.URL+target, strings.NewReader("build context"))
			if err != nil {
				t.Fatalf("new request: %v", err)
			}
			response, err := client.Do(req)
			if err != nil {
				t.Fatalf("request: %v", err)
			}
			response.Body.Close()

			if (response.StatusCode < 300 || response.StatusCode >= 400) && response.StatusCode != http.StatusForbidden {
				t.Fatalf("status = %d, want a redirect or 403", response.StatusCode)
			}
			if captured.method != "" {
				t.Fatalf("non-canonical build path reached upstream as %s %s", captured.method, captured.path)
			}
		})
	}
}

func newTestHandler(t *testing.T, upstream string) http.Handler {
	t.Helper()
	target, err := url.Parse(upstream)
	if err != nil {
		t.Fatalf("parse upstream: %v", err)
	}
	return newProxyHandler(target, nil)
}

func newTestHandlerWithBinds(t *testing.T, upstream, allowlist string) http.Handler {
	t.Helper()
	target, err := url.Parse(upstream)
	if err != nil {
		t.Fatalf("parse upstream: %v", err)
	}
	return newProxyHandler(target, parseBindAllowlist(allowlist))
}

// Vuln 4 regression: malformed JSON must fail closed (no upstream forward).
func TestContainerCreate_MalformedJSON_FailsClosed(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandler(t, upstream.URL)

	req := httptest.NewRequest("POST", "/v1.41/containers/create", strings.NewReader(`{not valid`))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code < 400 || rec.Code >= 500 {
		t.Errorf("expected 4xx, got %d body=%q", rec.Code, rec.Body.String())
	}
	if captured.method != "" {
		t.Errorf("upstream should not be called for malformed body, got %s %s", captured.method, captured.path)
	}
}

// Vuln 4 regression: Content-Encoding != identity must be rejected (would otherwise bypass HostConfig check).
func TestContainerCreate_GzipEncoding_Rejected(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandler(t, upstream.URL)

	var buf bytes.Buffer
	gz := gzip.NewWriter(&buf)
	if _, err := gz.Write([]byte(`{"HostConfig":{"Privileged":true}}`)); err != nil {
		t.Fatalf("gzip write: %v", err)
	}
	gz.Close()

	req := httptest.NewRequest("POST", "/v1.41/containers/create", &buf)
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Content-Encoding", "gzip")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code < 400 || rec.Code >= 500 {
		t.Errorf("expected 4xx, got %d body=%q", rec.Code, rec.Body.String())
	}
	if captured.method != "" {
		t.Errorf("upstream should not be called for gzip body, got %s %s", captured.method, captured.path)
	}
}

// Vuln 4 regression: non-JSON Content-Type must be rejected.
func TestContainerCreate_NonJSONContentType_Rejected(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandler(t, upstream.URL)

	// Safe body — only the Content-Type gate should block this. If the gate
	// is missing, the body parses fine and the request is forwarded.
	req := httptest.NewRequest("POST", "/v1.41/containers/create",
		strings.NewReader(`{"HostConfig":{}}`))
	req.Header.Set("Content-Type", "application/octet-stream")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code < 400 || rec.Code >= 500 {
		t.Errorf("expected 4xx, got %d body=%q", rec.Code, rec.Body.String())
	}
	if captured.method != "" {
		t.Errorf("upstream should not be called for non-json body, got %s %s", captured.method, captured.path)
	}
}

// Vuln 4 regression: oversized body must be rejected.
func TestContainerCreate_OversizeBody_Rejected(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandler(t, upstream.URL)

	// Build body larger than 1 MiB cap.
	huge := bytes.Repeat([]byte("a"), 2*1024*1024)
	body := []byte(`{"HostConfig":{"Image":"` + string(huge) + `"}}`)
	req := httptest.NewRequest("POST", "/v1.41/containers/create", bytes.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code < 400 || rec.Code >= 500 {
		t.Errorf("expected 4xx, got %d body=%q", rec.Code, rec.Body.String())
	}
	if captured.method != "" {
		t.Errorf("upstream should not be called for oversize body, got %s %s", captured.method, captured.path)
	}
}

// Charset parameter on application/json must remain accepted.
func TestContainerCreate_JSONWithCharset_Accepted(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandler(t, upstream.URL)

	req := httptest.NewRequest("POST", "/v1.41/containers/create",
		strings.NewReader(`{"HostConfig":{}}`))
	req.Header.Set("Content-Type", "application/json; charset=utf-8")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code != http.StatusOK {
		t.Errorf("expected 200, got %d body=%q", rec.Code, rec.Body.String())
	}
	if captured.path != "/v1.41/containers/create" {
		t.Errorf("expected upstream forward, got path=%q", captured.path)
	}
}

// Existing behavior regression: privileged must be blocked with 403.
func TestContainerCreate_Privileged_Blocked(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandler(t, upstream.URL)

	req := httptest.NewRequest("POST", "/v1.41/containers/create",
		strings.NewReader(`{"HostConfig":{"Privileged":true}}`))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code != http.StatusForbidden {
		t.Errorf("expected 403, got %d body=%q", rec.Code, rec.Body.String())
	}
	if captured.method != "" {
		t.Errorf("upstream should not be called for privileged container")
	}
}

func TestContainerCreate_UnsafeOptions_Blocked(t *testing.T) {
	tests := []struct {
		name          string
		hostConfig    string
		wantForbidden string
	}{
		{
			name:          "empty masked paths",
			hostConfig:    `{"MaskedPaths":[]}`,
			wantForbidden: "custom masked paths are not allowed",
		},
		{
			name:          "empty read-only paths",
			hostConfig:    `{"ReadonlyPaths":[]}`,
			wantForbidden: "custom read-only paths are not allowed",
		},
		{
			name:          "shortened masked paths",
			hostConfig:    `{"MaskedPaths":["/proc/kcore"]}`,
			wantForbidden: "custom masked paths are not allowed",
		},
		{
			name:          "inline seccomp allow",
			hostConfig:    `{"SecurityOpt":["seccomp={\"defaultAction\":\"SCMP_ACT_ALLOW\"}"]}`,
			wantForbidden: `security option "seccomp={\"defaultAction\":\"SCMP_ACT_ALLOW\"}" is not allowed`,
		},
		{
			name:          "inline seccomp errno",
			hostConfig:    `{"SecurityOpt":["seccomp={\"defaultAction\":\"SCMP_ACT_ERRNO\"}"]}`,
			wantForbidden: `security option "seccomp={\"defaultAction\":\"SCMP_ACT_ERRNO\"}" is not allowed`,
		},
		{
			name:          "seccomp unconfined equals",
			hostConfig:    `{"SecurityOpt":["seccomp=unconfined"]}`,
			wantForbidden: `security option "seccomp=unconfined" is not allowed`,
		},
		{
			name:          "seccomp unconfined colon",
			hostConfig:    `{"SecurityOpt":["seccomp:unconfined"]}`,
			wantForbidden: `security option "seccomp:unconfined" is not allowed`,
		},
		{
			name:          "apparmor unconfined",
			hostConfig:    `{"SecurityOpt":["apparmor=unconfined"]}`,
			wantForbidden: `security option "apparmor=unconfined" is not allowed`,
		},
		{
			name:          "label disable",
			hostConfig:    `{"SecurityOpt":["label=disable"]}`,
			wantForbidden: `security option "label=disable" is not allowed`,
		},
		{
			name:          "writable cgroups",
			hostConfig:    `{"SecurityOpt":["writable-cgroups=true"]}`,
			wantForbidden: `security option "writable-cgroups=true" is not allowed`,
		},
		{
			name:          "no new privileges false",
			hostConfig:    `{"SecurityOpt":["no-new-privileges=false"]}`,
			wantForbidden: `security option "no-new-privileges=false" is not allowed`,
		},
		{
			name:          "capability ALL",
			hostConfig:    `{"CapAdd":["ALL"]}`,
			wantForbidden: "capability ALL is not allowed",
		},
		{
			name:          "capability all lower case",
			hostConfig:    `{"CapAdd":["all"]}`,
			wantForbidden: "capability all is not allowed",
		},
		{
			name:          "capability with CAP_ prefix",
			hostConfig:    `{"CapAdd":["CAP_SYS_ADMIN"]}`,
			wantForbidden: "capability CAP_SYS_ADMIN is not allowed",
		},
		{
			name:          "capability bare SYS_ADMIN",
			hostConfig:    `{"CapAdd":["SYS_ADMIN"]}`,
			wantForbidden: "capability SYS_ADMIN is not allowed",
		},
		{
			name:          "capability SYS_TIME",
			hostConfig:    `{"CapAdd":["SYS_TIME"]}`,
			wantForbidden: "capability SYS_TIME is not allowed",
		},
		{
			name:          "capability BPF",
			hostConfig:    `{"CapAdd":["BPF"]}`,
			wantForbidden: "capability BPF is not allowed",
		},
		{
			name:          "host cgroup namespace",
			hostConfig:    `{"CgroupnsMode":"host"}`,
			wantForbidden: "host cgroup namespace mode is not allowed",
		},
		{
			name:          "host UTS namespace",
			hostConfig:    `{"UTSMode":"host"}`,
			wantForbidden: "host UTS namespace mode is not allowed",
		},
		{
			name:          "device cgroup rules",
			hostConfig:    `{"DeviceCgroupRules":["b *:* rwm"]}`,
			wantForbidden: "device cgroup rules are not allowed",
		},
		{
			name:          "device requests",
			hostConfig:    `{"DeviceRequests":[{"Driver":"nvidia","Count":1,"Capabilities":[["gpu"]]}]}`,
			wantForbidden: "device requests are not allowed",
		},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			var captured capturedRequest
			upstream := newCapturedUpstream(&captured)
			defer upstream.Close()
			handler := newTestHandler(t, upstream.URL)

			body := `{"HostConfig":` + tc.hostConfig + `}`
			req := httptest.NewRequest("POST", "/v1.41/containers/create", strings.NewReader(body))
			req.Header.Set("Content-Type", "application/json")
			rec := httptest.NewRecorder()
			handler.ServeHTTP(rec, req)

			if rec.Code != http.StatusForbidden {
				t.Errorf("expected 403, got %d body=%q", rec.Code, rec.Body.String())
			}
			if captured.method != "" {
				t.Errorf("upstream should not be called, got %s %s", captured.method, captured.path)
			}
			if !strings.Contains(rec.Body.String(), tc.wantForbidden) {
				t.Errorf("body %q does not contain %q", rec.Body.String(), tc.wantForbidden)
			}
		})
	}
}

func TestContainerCreate_AllowedBaseline_Forwarded(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandler(t, upstream.URL)

	body := `{"HostConfig":{"MaskedPaths":null,"ReadonlyPaths":null,"CapAdd":["NET_BIND_SERVICE","CAP_IPC_LOCK","sys_nice"],"SecurityOpt":["no-new-privileges:true"],"CgroupnsMode":"private","UTSMode":""}}`
	req := httptest.NewRequest("POST", "/v1.41/containers/create", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d body=%q", rec.Code, rec.Body.String())
	}
	if captured.path != "/v1.41/containers/create" {
		t.Errorf("expected upstream forward, got path=%q", captured.path)
	}
	if string(captured.body) != body {
		t.Errorf("forwarded body changed: %s", captured.body)
	}
}

type inspectResponse struct {
	status int
	body   string
}

func newInspectUpstream(responses map[string]inspectResponse) (*httptest.Server, *[]capturedRequest) {
	var requests []capturedRequest
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		requests = append(requests, capturedRequest{
			method: r.Method,
			path:   r.URL.Path,
			body:   body,
		})
		if r.Method != http.MethodGet {
			w.WriteHeader(http.StatusOK)
			return
		}
		response, ok := responses[r.URL.Path]
		if !ok {
			w.WriteHeader(http.StatusNotFound)
			return
		}
		w.WriteHeader(response.status)
		_, _ = io.WriteString(w, response.body)
	}))
	return server, &requests
}

func TestContainerCreate_NamespaceJoin(t *testing.T) {
	tests := []struct {
		name        string
		hostConfig  string
		inspect     map[string]inspectResponse
		wantCode    int
		wantBody    string
		wantForward bool
	}{
		{
			name:       "network mode joins labeled proxy",
			hostConfig: `{"NetworkMode":"container:filter-proxy"}`,
			inspect: map[string]inspectResponse{
				"/containers/filter-proxy/json": {status: http.StatusOK, body: `{"Config":{"Labels":{"harness-docker.namespace-join":"refused"}}}`},
			},
			wantCode: http.StatusForbidden,
			wantBody: "joining the namespaces of the harness proxy container filter-proxy is not allowed",
		},
		{
			name:       "pid mode joins labeled proxy",
			hostConfig: `{"PidMode":"container:socket-proxy"}`,
			inspect: map[string]inspectResponse{
				"/containers/socket-proxy/json": {status: http.StatusOK, body: `{"Config":{"Labels":{"harness-docker.namespace-join":"refused"}}}`},
			},
			wantCode: http.StatusForbidden,
			wantBody: "joining the namespaces of the harness proxy container socket-proxy is not allowed",
		},
		{
			name:       "sibling without label allowed",
			hostConfig: `{"NetworkMode":"container:sibling"}`,
			inspect: map[string]inspectResponse{
				"/containers/sibling/json": {status: http.StatusOK, body: `{"Config":{"Labels":{}}}`},
			},
			wantCode:    http.StatusOK,
			wantForward: true,
		},
		{
			name:       "inspect not found fails closed",
			hostConfig: `{"PidMode":"container:missing"}`,
			inspect:    map[string]inspectResponse{},
			wantCode:   http.StatusForbidden,
			wantBody:   "cannot inspect container missing for namespace sharing: status 404",
		},
		{
			name:       "inspect server error fails closed",
			hostConfig: `{"IpcMode":"container:broken"}`,
			inspect: map[string]inspectResponse{
				"/containers/broken/json": {status: http.StatusInternalServerError, body: `{}`},
			},
			wantCode: http.StatusForbidden,
			wantBody: "cannot inspect container broken for namespace sharing: status 500",
		},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			upstream, requests := newInspectUpstream(tc.inspect)
			defer upstream.Close()
			handler := newTestHandler(t, upstream.URL)

			body := `{"HostConfig":` + tc.hostConfig + `}`
			req := httptest.NewRequest("POST", "/v1.41/containers/create", strings.NewReader(body))
			req.Header.Set("Content-Type", "application/json")
			rec := httptest.NewRecorder()
			handler.ServeHTTP(rec, req)

			if rec.Code != tc.wantCode {
				t.Fatalf("status = %d, want %d body=%q", rec.Code, tc.wantCode, rec.Body.String())
			}
			forwarded := false
			for _, forwardedReq := range *requests {
				if forwardedReq.method == http.MethodPost && forwardedReq.path == "/v1.41/containers/create" {
					forwarded = true
					if string(forwardedReq.body) != body {
						t.Errorf("forwarded body changed: %s", forwardedReq.body)
					}
				}
			}
			if forwarded != tc.wantForward {
				t.Errorf("create forwarded = %v, want %v", forwarded, tc.wantForward)
			}
			if tc.wantBody != "" && !strings.Contains(rec.Body.String(), tc.wantBody) {
				t.Errorf("body %q does not contain %q", rec.Body.String(), tc.wantBody)
			}
		})
	}
}

// Existing behavior regression: safe body forwarded upstream.
func TestContainerCreate_Safe_Forwarded(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandler(t, upstream.URL)

	req := httptest.NewRequest("POST", "/v1.41/containers/create",
		strings.NewReader(`{"HostConfig":{}}`))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code != http.StatusOK {
		t.Errorf("expected 200, got %d body=%q", rec.Code, rec.Body.String())
	}
	if captured.path != "/v1.41/containers/create" {
		t.Errorf("expected upstream forward, got path=%q", captured.path)
	}
}

// Other endpoints (not containers/create) must not be subject to the
// JSON content-type / encoding gate.
func TestNonCreateEndpoint_PassesThroughUnchanged(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandler(t, upstream.URL)

	req := httptest.NewRequest("GET", "/v1.41/containers/json", nil)
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code != http.StatusOK {
		t.Errorf("expected 200, got %d body=%q", rec.Code, rec.Body.String())
	}
	if captured.path != "/v1.41/containers/json" {
		t.Errorf("expected upstream forward, got path=%q", captured.path)
	}
}

// The filter proxy mirrors the socket proxy's bind-source allowlist so a
// refused create carries the offending source instead of a bare Forbidden.
func TestContainerCreate_BindSourceAllowlist(t *testing.T) {
	tests := []struct {
		name          string
		allowlist     string
		body          string
		wantCode      int
		wantUpstream  bool
		wantForbidden string
	}{
		{
			name:         "allowed exact match",
			allowlist:    "/allowed,/other",
			body:         `{"HostConfig":{"Binds":["/allowed:/data"]}}`,
			wantCode:     http.StatusOK,
			wantUpstream: true,
		},
		{
			name:         "allowed nested path",
			allowlist:    "/allowed",
			body:         `{"HostConfig":{"Binds":["/allowed/sub/dir:/data"]}}`,
			wantCode:     http.StatusOK,
			wantUpstream: true,
		},
		{
			name:          "prefix trap refused",
			allowlist:     "/a/b",
			body:          `{"HostConfig":{"Binds":["/a/bc:/data"]}}`,
			wantCode:      http.StatusForbidden,
			wantForbidden: "bind mount source not allowed: /a/bc (not under ALLOWED_BIND_MOUNTS)",
		},
		{
			name:          "refused binds entry",
			allowlist:     "/allowed",
			body:          `{"HostConfig":{"Binds":["/tmp/secret:/data"]}}`,
			wantCode:      http.StatusForbidden,
			wantForbidden: "bind mount source not allowed: /tmp/secret (not under ALLOWED_BIND_MOUNTS)",
		},
		{
			name:         "anonymous volume ignored",
			allowlist:    "/allowed",
			body:         `{"HostConfig":{"Binds":["/data"]}}`,
			wantCode:     http.StatusOK,
			wantUpstream: true,
		},
		{
			name:         "root entry allows every absolute source",
			allowlist:    "/",
			body:         `{"HostConfig":{"Binds":["/tmp/anything:/data","/:/root-target"]}}`,
			wantCode:     http.StatusOK,
			wantUpstream: true,
		},
		{
			name:         "root entry allows nested sources",
			allowlist:    "/",
			body:         `{"HostConfig":{"Mounts":[{"Type":"bind","Source":"/tmp/deep/nested","Target":"/data"}]}}`,
			wantCode:     http.StatusOK,
			wantUpstream: true,
		},
		{
			name:          "refused mounts bind",
			allowlist:     "/allowed",
			body:          `{"HostConfig":{"Mounts":[{"Type":"bind","Source":"/tmp/other","Target":"/data"}]}}`,
			wantCode:      http.StatusForbidden,
			wantForbidden: "bind mount source not allowed: /tmp/other (not under ALLOWED_BIND_MOUNTS)",
		},
		{
			name:         "allowed mounts bind",
			allowlist:    "/allowed",
			body:         `{"HostConfig":{"Mounts":[{"Type":"bind","Source":"/allowed/sub","Target":"/data"}]}}`,
			wantCode:     http.StatusOK,
			wantUpstream: true,
		},
		{
			name:         "named volume ignored",
			allowlist:    "/allowed",
			body:         `{"HostConfig":{"Binds":["myvolume:/data"]}}`,
			wantCode:     http.StatusOK,
			wantUpstream: true,
		},
		{
			name:         "empty allowlist disables the check",
			allowlist:    "",
			body:         `{"HostConfig":{"Binds":["/anything:/data"]}}`,
			wantCode:     http.StatusOK,
			wantUpstream: true,
		},
		{
			name:         "cleaned and trailing-slash sources pass",
			allowlist:    "/allowed/",
			body:         `{"HostConfig":{"Binds":["/allowed/./sub:/data"]}}`,
			wantCode:     http.StatusOK,
			wantUpstream: true,
		},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			var captured capturedRequest
			upstream := newCapturedUpstream(&captured)
			defer upstream.Close()
			handler := newTestHandlerWithBinds(t, upstream.URL, tc.allowlist)

			req := httptest.NewRequest("POST", "/v1.41/containers/create", strings.NewReader(tc.body))
			req.Header.Set("Content-Type", "application/json")
			rec := httptest.NewRecorder()
			handler.ServeHTTP(rec, req)

			if rec.Code != tc.wantCode {
				t.Fatalf("status = %d, want %d body=%q", rec.Code, tc.wantCode, rec.Body.String())
			}
			if tc.wantUpstream {
				if captured.method == "" {
					t.Fatalf("request was not forwarded upstream")
				}
				if string(captured.body) != tc.body {
					t.Errorf("forwarded body changed: %s", captured.body)
				}
				return
			}
			if captured.method != "" {
				t.Errorf("upstream should not be called for refused bind source, got %s %s", captured.method, captured.path)
			}
			if tc.wantForbidden != "" && !strings.Contains(rec.Body.String(), tc.wantForbidden) {
				t.Errorf("body %q does not contain %q", rec.Body.String(), tc.wantForbidden)
			}
		})
	}
}

// Stripped Docker socket mounts never reach the socket proxy, so the
// bind-source check (which runs after stripping) must not refuse them.
func TestContainerCreate_StrippedSocketMountNotRefused(t *testing.T) {
	var captured capturedRequest
	upstream := newCapturedUpstream(&captured)
	defer upstream.Close()
	handler := newTestHandlerWithBinds(t, upstream.URL, "/allowed")

	body := `{"Image":"alpine","HostConfig":{"Binds":["/var/run/docker.sock:/var/run/docker.sock","/allowed:/data"]}}`
	req := httptest.NewRequest("POST", "/v1.41/containers/create", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("status = %d, want 200 body=%q", rec.Code, rec.Body.String())
	}
	if captured.method == "" {
		t.Fatalf("request was not forwarded upstream")
	}
	if strings.Contains(string(captured.body), "docker.sock") {
		t.Errorf("socket mount was not stripped from forwarded body: %s", captured.body)
	}
	if !strings.Contains(string(captured.body), "/allowed:/data") {
		t.Errorf("allowed bind was lost from forwarded body: %s", captured.body)
	}
}

// parseBindAllowlist must clean entries and drop empty ones; a whitespace-only
// value disables the check like an unset variable.
func TestParseBindAllowlist(t *testing.T) {
	if got := parseBindAllowlist(""); got != nil {
		t.Errorf("empty value = %v, want nil", got)
	}
	if got := parseBindAllowlist("  "); got != nil {
		t.Errorf("whitespace value = %v, want nil", got)
	}
	got := parseBindAllowlist("/a/b/,/c//d, ,/e/")
	want := []string{"/a/b", "/c/d", "/e"}
	if len(got) != len(want) {
		t.Fatalf("got %v, want %v", got, want)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("got %v, want %v", got, want)
		}
	}
}
