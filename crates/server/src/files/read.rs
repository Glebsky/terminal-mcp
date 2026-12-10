//! `file_read`: one chunk of a file, read from the handle that was judged.
use super::{
    Files,
    error::{Refusal, failure},
    held::{Want, hold},
};
use mcp_terminal_core::{FILE_READ, json::Json, text};
use std::io::{self, Read, Seek, SeekFrom};

impl Files {
    /// `file_read`: one chunk of at most `MAX_FILE_BYTES`. A UTF-8 chunk never splits a character.
    pub fn read(
        &self,
        input: &str,
        cwd: &str,
        base64: bool,
        offset: u64,
        length: Option<u64>,
    ) -> Result<Json, Refusal> {
        let (target, _) = self.locate(input, cwd, Some(FILE_READ))?;
        self.read_at(input, &target, base64, offset, length)
    }
    /// What `read` answers about `target`, the path `locate` let through for `input`.
    pub(super) fn read_at(
        &self,
        input: &str,
        target: &str,
        base64: bool,
        offset: u64,
        length: Option<u64>,
    ) -> Result<Json, Refusal> {
        let held = hold(target, Want::Bytes, true)
            .map_err(|error| failure(&error, "open", Some(target)))?;
        // Open, it is judged once more, by where the handle is. From here on only the handle is read.
        self.admit(&held, input, target, Some(FILE_READ))?;
        let mut file = held.file;
        let meta = file
            .metadata()
            .map_err(|error| failure(&error, "fstat", None))?;
        if meta.is_dir() {
            return Err(Refusal::IsDirectory(target.to_owned()));
        }
        let size = meta.len();
        let print = if self.v2 {
            let whole = super::fingerprint(&mut file);
            Some(whole.map_err(|error| failure(&error, "read", None))?)
        } else {
            None
        };
        let marked = |mut answer: Json| {
            if let (Json::Map(fields), Some(print)) = (&mut answer, &print) {
                fields.push(("fingerprint", Json::Str(print.clone())));
            }
            answer
        };
        let wanted = length.unwrap_or(self.max_bytes).min(self.max_bytes);
        if offset >= size {
            return Ok(marked(chunk(target, size, offset, &[], base64)));
        }
        // UTF-8: up to 3 bytes on both sides of the request, so that neither edge splits a character.
        let (lead, extra) = if base64 { (0, 0) } else { (offset.min(3), 3) };
        let from = offset - lead;
        let span = lead
            .saturating_add(wanted)
            .saturating_add(extra)
            .min(size - from);
        let unread = |error: io::Error| failure(&error, "read", None);
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(from)).map_err(unread)?;
        file.take(span).read_to_end(&mut bytes).map_err(unread)?;
        let (start, end) = if base64 {
            (0, bytes.len())
        } else {
            let wanted = usize::try_from(wanted).unwrap_or(usize::MAX);
            text::utf8_slice(&bytes, lead as usize, wanted)
        };
        Ok(marked(chunk(
            target,
            size,
            from + start as u64,
            &bytes[start..end],
            base64,
        )))
    }
}

/// The answer of one read (`chunkResult` of the reference).
pub(super) fn chunk(path: &str, size: u64, offset: u64, bytes: &[u8], base64: bool) -> Json {
    let count = bytes.len() as u64;
    let truncated = offset + count < size;
    let mut fields = vec![
        ("path", Json::Str(path.to_owned())),
        ("size", Json::Num(size)),
        ("offset", Json::Num(offset)),
        ("bytes_read", Json::Num(count)),
        ("truncated", Json::Bool(truncated)),
    ];
    if truncated {
        fields.push(("next_offset", Json::Num(offset + count)));
    }
    let (encoding, data) = if base64 {
        ("base64", text::base64(bytes))
    } else {
        ("utf8", String::from_utf8_lossy(bytes).into_owned())
    };
    fields.push(("encoding", Json::Str(encoding.to_owned())));
    fields.push(("data", Json::Str(data)));
    Json::Map(fields)
}
