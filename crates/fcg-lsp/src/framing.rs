use std::io::{BufRead, Write};

use serde_json::Value;

use crate::error::LspError;

/// Hard cap on a single LSP or JSON-RPC frame body (4 MiB).
/// Mirrors Runrail Desktop's `MAX_FRAME_BYTES` invariant.
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Maximum number of HTTP-style header lines before the blank separator in an LSP message.
const MAX_HEADER_LINES: usize = 32;

/// Maximum byte length of a single LSP header line.
const MAX_HEADER_LINE_BYTES: usize = 4096;

/// Writes a single LSP JSON-RPC message framed with `Content-Length: <len>\r\n\r\n`.
pub fn write_lsp_frame<W: Write>(writer: &mut W, payload: &Value) -> Result<(), LspError> {
    let body = serde_json::to_vec(payload)?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(LspError::FrameTooLarge {
            limit: MAX_FRAME_BYTES,
        });
    }
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer.write_all(header.as_bytes())?;
    writer.write_all(&body)?;
    writer.flush()?;
    Ok(())
}

/// Reads a single LSP JSON-RPC message framed with `Content-Length`, enforcing `max_bytes`.
///
/// Returns `Ok(None)` on clean EOF before any header bytes are read.
pub fn read_lsp_frame<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<Value>, LspError> {
    let mut content_length: Option<usize> = None;
    let mut header_count: usize = 0;

    loop {
        let Some(line) = read_bounded_line_raw(reader, MAX_HEADER_LINE_BYTES)? else {
            if header_count == 0 {
                return Ok(None);
            }
            return Err(LspError::ServerClosed);
        };

        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if header_count == 0 {
                // Skip stray blank lines between frames (some servers emit trailing CRLF).
                continue;
            }
            break;
        }

        header_count += 1;
        if header_count > MAX_HEADER_LINES {
            return Err(LspError::Protocol(
                "LSP message exceeded maximum header count".into(),
            ));
        }

        if let Some((name, val)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("Content-Length") {
                let parsed = val.trim().parse::<usize>().map_err(|_| {
                    LspError::Protocol(format!("invalid Content-Length header: {}", val.trim()))
                })?;
                if parsed > max_bytes {
                    return Err(LspError::FrameTooLarge { limit: max_bytes });
                }
                content_length = Some(parsed);
            }
        }
    }

    let len =
        content_length.ok_or_else(|| LspError::Protocol("missing Content-Length header".into()))?;
    if len == 0 {
        return Err(LspError::Protocol("empty LSP message body".into()));
    }
    if len > max_bytes {
        return Err(LspError::FrameTooLarge { limit: max_bytes });
    }

    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            LspError::ServerClosed
        } else {
            LspError::Io(err)
        }
    })?;

    let value: Value = serde_json::from_slice(&body)?;
    Ok(Some(value))
}

/// Writes a single newline-delimited JSON-RPC frame (used by `fcg lsp serve`).
pub fn write_jsonl_frame<W: Write>(writer: &mut W, payload: &Value) -> Result<(), LspError> {
    let serialized = serde_json::to_string(payload)?;
    if serialized.len() > MAX_FRAME_BYTES {
        return Err(LspError::FrameTooLarge {
            limit: MAX_FRAME_BYTES,
        });
    }
    writer.write_all(serialized.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

/// Reads a single newline-delimited JSON-RPC frame, enforcing a hard byte cap.
///
/// Returns `Ok(None)` on clean EOF.
pub fn read_jsonl_frame<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<Value>, LspError> {
    loop {
        let Some(line) = read_bounded_line_raw(reader, max_bytes)? else {
            return Ok(None);
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed)?;
        return Ok(Some(value));
    }
}

fn read_bounded_line_raw<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, LspError> {
    let mut buf = Vec::with_capacity(256);
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos + 1 > max_bytes {
                return Err(LspError::FrameTooLarge { limit: max_bytes });
            }
            buf.extend_from_slice(&available[..=pos]);
            reader.consume(pos + 1);
            break;
        }
        if buf.len() + available.len() > max_bytes {
            return Err(LspError::FrameTooLarge { limit: max_bytes });
        }
        buf.extend_from_slice(available);
        let len = available.len();
        reader.consume(len);
    }
    let text = String::from_utf8(buf)
        .map_err(|_| LspError::Protocol("non-UTF-8 bytes in JSON-RPC stream".into()))?;
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn lsp_frame_roundtrip() {
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        });
        let mut wire = Vec::new();
        write_lsp_frame(&mut wire, &msg).unwrap();

        let mut reader = Cursor::new(wire);
        let decoded = read_lsp_frame(&mut reader, MAX_FRAME_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(decoded, msg);
        assert!(read_lsp_frame(&mut reader, MAX_FRAME_BYTES)
            .unwrap()
            .is_none());
    }

    #[test]
    fn lsp_frame_rejects_oversized_content_length() {
        let raw = b"Content-Length: 9999999\r\n\r\n{}";
        let mut reader = Cursor::new(&raw[..]);
        let err = read_lsp_frame(&mut reader, 1024).unwrap_err();
        assert_eq!(err.code(), "LSP_FRAME_TOO_LARGE");
    }

    #[test]
    fn jsonl_frame_rejects_oversized_line() {
        let raw = vec![b'a'; 256];
        let mut reader = Cursor::new(raw);
        let err = read_jsonl_frame(&mut reader, 64).unwrap_err();
        assert_eq!(err.code(), "LSP_FRAME_TOO_LARGE");
    }
}
