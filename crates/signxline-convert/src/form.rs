//! A `multipart/form-data` body (RFC 7578) of fixed fields and one file.
//! `reqwest` can write one too, but only with a further package. Every name
//! written is signxline's own, never the caller's, so nothing needs escaping.

use uuid::Uuid;

pub(crate) struct Form {
    boundary: String,
    body: Vec<u8>,
}

impl Form {
    /// A form with a random boundary. A document cannot hold it but by a
    /// guess of 122 random bits.
    pub(crate) fn new() -> Form {
        Form::with_boundary(format!("signxline-{}", Uuid::new_v4().simple()))
    }

    fn with_boundary(boundary: String) -> Form {
        Form {
            boundary,
            body: Vec::new(),
        }
    }

    pub(crate) fn field(mut self, name: &'static str, value: &'static str) -> Form {
        self.part(&format!("name=\"{name}\""), value.as_bytes());
        self
    }

    /// The document, in the field `files`.
    pub(crate) fn file(mut self, file_name: &str, content: &[u8]) -> Form {
        let params = format!("name=\"files\"; filename=\"{file_name}\"");
        self.body.reserve(content.len() + 512);
        self.part(&params, content);
        self
    }

    fn part(&mut self, params: &str, content: &[u8]) {
        let head = format!(
            "--{}\r\nContent-Disposition: form-data; {params}\r\n\r\n",
            self.boundary
        );
        self.body.extend_from_slice(head.as_bytes());
        self.body.extend_from_slice(content);
        self.body.extend_from_slice(b"\r\n");
    }

    /// The `Content-Type` and the body.
    pub(crate) fn finish(mut self) -> (String, Vec<u8>) {
        let end = format!("--{}--\r\n", self.boundary);
        self.body.extend_from_slice(end.as_bytes());
        let content_type = format!("multipart/form-data; boundary={}", self.boundary);
        (content_type, self.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_bytes() {
        let (content_type, body) = Form::with_boundary("B".to_owned())
            .field("a", "true")
            .file("document.docx", b"x\r\n--B-\xff")
            .finish();
        assert_eq!(content_type, "multipart/form-data; boundary=B");
        let expected = b"--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\ntrue\r\n\
            --B\r\nContent-Disposition: form-data; name=\"files\"; filename=\"document.docx\"\r\n\r\n\
            x\r\n--B-\xff\r\n--B--\r\n";
        assert_eq!(body, expected);
    }

    #[test]
    fn boundaries_differ() {
        assert_ne!(Form::new().finish().0, Form::new().finish().0);
    }
}
