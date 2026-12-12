//! Media to Buffer's upload service (`https://uploads.buffer.com`), which
//! speaks tus 1.0.0: a file of up to 100 MB in the request that creates the
//! upload, a larger one in 48 MB parts sent with PATCH. The answer to the
//! last byte is the asset, whose `id` a post attaches.
//!
//! The service answers HTTP statuses, not GraphQL errors, with bodies that
//! are JSON or plain text; the status decides.

use std::path::Path;
use std::time::Duration;

use pk_cli_core::transport::{HttpRequest, HttpResponse, Transport};
use pk_cli_core::{block_on, CliError, Reason};
use serde_json::{json, Value};

use crate::client::{printable, Client, MAX_WAIT, RATE_LIMITED};

/// Buffer's upload service.
pub const UPLOAD_ROOT: &str = "https://uploads.buffer.com";

/// One request carries at most this many bytes.
pub const SINGLE_MAX: u64 = 100 * 1024 * 1024;

/// The part size for a larger file, under the 100 MB a request may carry.
pub const PART: u64 = 48 * 1024 * 1024;

/// The largest video Buffer stores (1 GB, in binary units).
pub const VIDEO_MAX: u64 = 1024 * 1024 * 1024;

/// How long one request may take: a 100 MB body on a slow uplink, plus the
/// thumbnail Buffer makes before it answers.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// The video extensions Buffer reads (its Hosting Media guide).
pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "m4v", "avi", "webm"];

/// A local video checked before any request: it exists, it is a format
/// Buffer reads, and it is within Buffer's size limit. Answers its size.
pub fn check_video(path: &Path) -> Result<u64, CliError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        return Err(CliError::Usage(format!(
            "{} is not a video Buffer takes ({})",
            path.display(),
            VIDEO_EXTENSIONS.join(", ")
        )));
    }
    let meta = std::fs::metadata(path)
        .map_err(|e| CliError::Usage(format!("cannot read {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(CliError::Usage(format!("{} is not a file", path.display())));
    }
    let size = meta.len();
    if size == 0 {
        return Err(CliError::Usage(format!("{} is empty", path.display())));
    }
    if size > VIDEO_MAX {
        return Err(CliError::Usage(format!(
            "{} is {} bytes; Buffer takes videos of up to 1 GB",
            path.display(),
            size
        )));
    }
    Ok(size)
}

/// tus `Upload-Metadata`: comma-separated `key base64(value)` pairs.
pub fn metadata(filename: &str, organization: &str) -> String {
    format!(
        "filename {},organizationId {}",
        base64(filename.as_bytes()),
        base64(organization.as_bytes())
    )
}

/// Standard base64 with padding, for tus metadata.
pub fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            A[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// The upload service, with the key of `client`.
pub struct Uploader<'c, 'a, T: Transport> {
    pub client: &'c Client<'a, T>,
    pub root: String,
}

impl<T: Transport> Uploader<'_, '_, T> {
    /// Upload `path` into `organization` and answer the asset Buffer
    /// stored. The file is checked first ([`check_video`] for a video).
    pub fn upload(&self, path: &Path, organization: &str) -> Result<Value, CliError> {
        let size = std::fs::metadata(path)
            .map_err(|e| CliError::Usage(format!("cannot read {}: {e}", path.display())))?
            .len();
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| CliError::Usage(format!("{} has no file name", path.display())))?;
        let meta = metadata(filename, organization);
        let url = format!("{}/uploads", self.root.trim_end_matches('/'));
        pk_cli_core::transport::require_secure_url(&url)?;
        if size <= SINGLE_MAX {
            let bytes = std::fs::read(path)
                .map_err(|e| CliError::Usage(format!("cannot read {}: {e}", path.display())))?;
            let resp = self.send(|| {
                HttpRequest::new("POST", url.clone())
                    .header("Tus-Resumable", "1.0.0")
                    .header("Content-Type", "application/offset+octet-stream")
                    .header("Upload-Length", size.to_string())
                    .header("Upload-Metadata", meta.clone())
                    .bytes(bytes.clone())
            })?;
            return asset(&resp, &[200, 201]);
        }
        // Create the upload without a body, then send it in parts.
        let created = self.send(|| {
            HttpRequest::new("POST", url.clone())
                .header("Tus-Resumable", "1.0.0")
                .header("Upload-Length", size.to_string())
                .header("Upload-Metadata", meta.clone())
        })?;
        if created.status != 201 {
            return Err(upload_error(&created));
        }
        let location = created.header_value("location").ok_or_else(|| {
            CliError::Upstream("Buffer created the upload without its URL".into())
        })?;
        let part_url = self.same_host(location)?;
        let mut file = std::fs::File::open(path)
            .map_err(|e| CliError::Usage(format!("cannot read {}: {e}", path.display())))?;
        let mut offset: u64 = 0;
        while offset < size {
            let len = PART.min(size - offset);
            let mut buf = vec![0u8; len as usize];
            std::io::Read::read_exact(&mut file, &mut buf)
                .map_err(|e| CliError::Other(format!("reading {}: {e}", path.display())))?;
            if self.client.is_verbose() {
                eprintln!("uploading bytes {offset}..{} of {size}", offset + len);
            }
            let resp = self.send(|| {
                HttpRequest::new("PATCH", part_url.clone())
                    .header("Tus-Resumable", "1.0.0")
                    .header("Content-Type", "application/offset+octet-stream")
                    .header("Upload-Offset", offset.to_string())
                    .bytes(buf.clone())
            })?;
            offset += len;
            match resp.status {
                204 if offset < size => {}
                200 | 201 if offset >= size => return asset(&resp, &[200, 201]),
                _ => return Err(upload_error(&resp)),
            }
        }
        Err(CliError::Upstream(
            "Buffer took every byte without answering with the asset".into(),
        ))
    }

    /// The URL tus answered for the upload, which gets the key only on the
    /// upload service's own host.
    fn same_host(&self, location: &str) -> Result<String, CliError> {
        let root = self.root.trim_end_matches('/');
        let url = if location.starts_with('/') {
            format!("{root}{location}")
        } else {
            location.to_string()
        };
        let host = |u: &str| {
            u.split("://")
                .nth(1)
                .and_then(|r| r.split('/').next())
                .map(str::to_ascii_lowercase)
        };
        if host(&url).is_none() || host(&url) != host(root) {
            return Err(CliError::Upstream(
                "Buffer answered an upload URL on another host; the key is not sent there".into(),
            ));
        }
        pk_cli_core::transport::require_secure_url(&url)?;
        Ok(url)
    }

    /// One request with the key, sent again after a 429 that asks for a
    /// short wait. Nothing else is retried: a part sent twice is refused by
    /// its offset, and a whole upload sent twice is a second asset.
    fn send(&self, build: impl Fn() -> HttpRequest) -> Result<HttpResponse, CliError> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let req = self.client.authorize(build()).timeout(REQUEST_TIMEOUT);
            let resp = block_on(self.client.transport().send(req))?;
            if resp.status != 429 || attempt >= 3 {
                return Ok(resp);
            }
            match resp.retry_after(crate::now() as i64) {
                Some(w) if w <= MAX_WAIT => (self.client.sleep)(w),
                _ => return Ok(resp),
            }
        }
    }
}

/// The asset in an answer whose status is one of `ok`.
fn asset(resp: &HttpResponse, ok: &[u16]) -> Result<Value, CliError> {
    if !ok.contains(&resp.status) {
        return Err(upload_error(resp));
    }
    let v: Value = serde_json::from_str(&resp.body).map_err(|_| {
        CliError::Upstream(format!(
            "Buffer answered the upload with {} and a body that is not JSON",
            resp.status
        ))
    })?;
    if v["id"].as_str().is_none_or(str::is_empty) {
        return Err(CliError::Upstream(
            "Buffer answered the upload without an asset id".into(),
        ));
    }
    Ok(v)
}

/// An upload's error status, mapped.
pub fn upload_error(resp: &HttpResponse) -> CliError {
    let bfr = crate::bfr();
    let said = serde_json::from_str::<Value>(&resp.body)
        .ok()
        .and_then(|v| {
            v["error"]
                .as_str()
                .or_else(|| v["message"].as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| resp.body.trim().to_string());
    let said = printable(&said, 300);
    let status = resp.status;
    let what = if said.is_empty() {
        format!("Buffer's upload service answered {status}")
    } else {
        format!("Buffer's upload service answered {status} ({said})")
    };
    match status {
        401 => CliError::Auth(what)
            .because(Reason::CredentialRefused)
            .with_remedy(crate::client::login_remedy()),
        403 => CliError::Auth(what)
            .because(Reason::Forbidden)
            .with_remedy(format!(
                "the key needs the assets:write scope, and the organization must be yours (`{bfr} \
             account`)"
            )),
        413 | 415 | 422 => CliError::Usage(what).because(Reason::BadRequest),
        400 => CliError::Upstream(what).because(Reason::BadRequest),
        429 => {
            let mut e = CliError::Upstream(format!(
                "Buffer's upload limit: {what} (30 uploads a minute, 300 an hour)"
            ))
            .because(RATE_LIMITED);
            if let Some(w) = resp.retry_after(crate::now() as i64) {
                e = e.with_remedy(format!("try again in {}s", w.as_secs()));
            }
            e
        }
        _ => CliError::Upstream(what),
    }
}

/// The asset fields a person or a scheduler reads, from the upload's answer
/// or the `assets` query.
pub fn asset_json(v: &Value) -> Value {
    let mut out = json!({
        "id": v["id"],
        "type": v["type"],
        "status": v["status"],
        "mime_type": v["mimeType"],
    });
    if let Some(size) = v["size"].as_u64() {
        out["size"] = size.into();
    }
    let video = &v["video"];
    if video.is_object() {
        out["video"] = json!({
            "width": video["width"],
            "height": video["height"],
            "duration_ms": video["durationMs"],
            "video_codec": video["videoCodec"],
            "audio_codec": video["audioCodec"],
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"clip.mp4"), "Y2xpcC5tcDQ=");
        assert_eq!(
            metadata("a.mp4", "org1"),
            format!(
                "filename {},organizationId {}",
                base64(b"a.mp4"),
                base64(b"org1")
            )
        );
    }

    #[test]
    fn upload_errors_map() {
        assert_eq!(upload_error(&HttpResponse::new(401, "")).exit_code(), 3);
        assert_eq!(upload_error(&HttpResponse::new(403, "")).exit_code(), 3);
        let e = upload_error(&HttpResponse::new(415, "Unsupported file type"));
        assert_eq!(e.exit_code(), 2);
        assert!(e.message().contains("Unsupported file type"));
        let e = upload_error(&HttpResponse::new(
            422,
            r#"{"error":"The video is damaged."}"#,
        ));
        assert_eq!(e.exit_code(), 2);
        assert!(e.message().contains("damaged"));
        let e = upload_error(&HttpResponse::new(429, "").header("Retry-After", "40"));
        assert_eq!(e.reason(), Some(RATE_LIMITED));
        assert_eq!(upload_error(&HttpResponse::new(502, "")).exit_code(), 5);
    }

    #[test]
    fn a_video_is_checked_before_any_request() {
        let dir = std::env::temp_dir().join(format!("bfr-upload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ok = dir.join("clip.mp4");
        std::fs::write(&ok, b"not really a video").unwrap();
        assert_eq!(check_video(&ok).unwrap(), 18);
        let empty = dir.join("empty.mp4");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(check_video(&empty).unwrap_err().exit_code(), 2);
        let gif = dir.join("clip.gif");
        std::fs::write(&gif, b"x").unwrap();
        assert_eq!(check_video(&gif).unwrap_err().exit_code(), 2);
        assert_eq!(
            check_video(&dir.join("missing.mp4"))
                .unwrap_err()
                .exit_code(),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
