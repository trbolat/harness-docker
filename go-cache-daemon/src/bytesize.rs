//! The sizes given on the command line.

/// A positive number of bytes, or one suffixed MB or GB (binary units).
pub fn parse(text: &str) -> Result<i64, String> {
    let (number, shift) = match (text.strip_suffix("MB"), text.strip_suffix("GB")) {
        (Some(number), _) => (number, 20),
        (_, Some(number)) => (number, 30),
        _ => (text, 0),
    };
    match number.parse::<i64>() {
        Ok(n) if n > 0 && n <= i64::MAX >> shift => Ok(n << shift),
        _ => Err(format!("size {text:?}: want a positive number of bytes, NNMB or NNGB")),
    }
}

/// One decimal in the largest unit of parse that fits, for people to read.
pub fn format(bytes: i64) -> String {
    match bytes {
        1_073_741_824.. => format!("{:.1}GB", bytes as f64 / 1_073_741_824.0),
        1_048_576.. => format!("{:.1}MB", bytes as f64 / 1_048_576.0),
        _ => format!("{bytes} bytes"),
    }
}
