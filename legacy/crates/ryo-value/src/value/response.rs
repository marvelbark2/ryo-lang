use std::borrow::Cow;

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: String,
    pub content_type: Cow<'static, str>,
    pub redirect_location: Option<String>,
}

impl Response {
    pub fn text<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: body.as_ref().to_owned(),
            content_type: Cow::Borrowed("text/plain"),
            redirect_location: None,
        }
    }

    pub fn json<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: body.as_ref().to_owned(),
            content_type: Cow::Borrowed("application/json"),
            redirect_location: None,
        }
    }

    /// Create a JSON response taking ownership of the body string (zero-copy).
    pub fn json_owned(body: String) -> Self {
        Self {
            status: 200,
            body,
            content_type: Cow::Borrowed("application/json"),
            redirect_location: None,
        }
    }

    pub fn redirect<S: AsRef<str>>(location: S) -> Self {
        Self {
            status: 302,
            body: String::new(),
            content_type: Cow::Borrowed("text/plain"),
            redirect_location: Some(location.as_ref().to_owned()),
        }
    }

    pub fn not_found() -> Self {
        Self {
            status: 404,
            body: "Not found".to_owned(),
            content_type: Cow::Borrowed("text/plain"),
            redirect_location: None,
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }
}
