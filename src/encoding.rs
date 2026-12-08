//! Shared Accept-Encoding negotiation for gateway and isolated static workers.
use std::collections::BTreeMap;
use laravel::axum::http::{HeaderMap, HeaderName, header};

#[derive(Debug, Default)]
pub struct AcceptEncoding {
    weights: BTreeMap<String, u16>,
}

fn quality(raw: &str) -> Result<u16, ()> {
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    if !matches!(whole, "0" | "1") || fraction.len() > 3
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(());
    }
    if whole == "1" {
        return if fraction.bytes().all(|b| b == b'0') { Ok(1000) } else { Err(()) };
    }
    let mut value = 0u16;
    let mut place = 100u16;
    for byte in fraction.bytes() {
        value += u16::from(byte - b'0') * place;
        place /= 10;
    }
    Ok(value)
}

impl AcceptEncoding {
    pub fn parse(headers: &HeaderMap) -> Result<Self, ()> {
        let mut weights = BTreeMap::new();
        let mut count = 0usize;
        for field in headers.get_all(header::ACCEPT_ENCODING) {
            for entry in field.to_str().map_err(|_| ())?.split(',').map(str::trim) {
                if entry.is_empty() {
                    continue;
                }
                count += 1;
                if count > 128 {
                    return Err(());
                }
                let mut parts = entry.split(';');
                let name = parts.next().ok_or(())?.trim().to_ascii_lowercase();
                if HeaderName::from_bytes(name.as_bytes()).is_err() {
                    return Err(());
                }
                let q = match parts.next() {
                    Some(parameter) => {
                        let (name, value) = parameter.trim().split_once('=').ok_or(())?;
                        if !name.trim().eq_ignore_ascii_case("q") || parts.next().is_some() {
                            return Err(());
                        }
                        quality(value.trim())?
                    }
                    None => 1000,
                };
                // Conflicting duplicate entries take the more restrictive weight.
                weights.entry(name).and_modify(|old: &mut u16| *old = (*old).min(q)).or_insert(q);
            }
        }
        Ok(Self { weights })
    }

    pub fn quality(&self, coding: &str) -> u16 {
        if let Some(&q) = self.weights.get(coding) {
            return q;
        }
        if coding == "identity" {
            return if self.weights.get("*") == Some(&0) { 0 } else { 1000 };
        }
        // For an absent/empty field we choose the conservative identity
        // representation. An explicitly accepted coding can win a tie.
        self.weights.get("*").copied().unwrap_or(0)
    }
}

pub fn compressible(content_type: &str) -> bool {
    let mime = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    (mime.starts_with("text/") && mime != "text/event-stream")
        || matches!(mime.as_str(), "application/javascript" | "application/json"
            | "application/xml" | "application/xhtml+xml" | "application/wasm"
            | "image/svg+xml")
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use laravel::axum::http::HeaderValue;

    #[test]
    fn encoding_weights() {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip;q=0.5, br, *;q=0"));
        let ae = AcceptEncoding::parse(&h).unwrap();
        assert_eq!(ae.quality("gzip"), 500);
        assert_eq!(ae.quality("br"), 1000);
        assert_eq!(ae.quality("zstd"), 0);
        assert_eq!(ae.quality("identity"), 0);
    }

    #[test]
    fn explicit_zero_and_duplicate() {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, gzip;q=0, *;q=1"));
        let ae = AcceptEncoding::parse(&h).unwrap();
        assert_eq!(ae.quality("gzip"), 0);
        assert_eq!(ae.quality("identity"), 1000);
        assert_eq!(ae.quality("br"), 1000);
    }
}
