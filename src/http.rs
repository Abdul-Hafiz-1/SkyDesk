//! Zero-dependency native Windows HTTP/HTTPS client using winhttp.dll.
//! Replaces PowerShell Invoke-RestMethod to eliminate ~400–900 ms process-spawn overhead
//! and enforce a strict timeout (default 4.5 s) for the ≤ 5 s latency ceiling.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::ptr;

    type HInternet = *mut c_void;

    const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            agent: *const u16,
            access_type: u32,
            proxy: *const u16,
            proxy_bypass: *const u16,
            flags: u32,
        ) -> HInternet;
        fn WinHttpSetTimeouts(
            session: HInternet,
            resolve_ms: i32,
            connect_ms: i32,
            send_ms: i32,
            receive_ms: i32,
        ) -> i32;
        fn WinHttpConnect(session: HInternet, server: *const u16, port: u16, reserved: u32) -> HInternet;
        fn WinHttpOpenRequest(
            connect: HInternet,
            verb: *const u16,
            object_name: *const u16,
            version: *const u16,
            referrer: *const u16,
            accept_types: *const *const u16,
            flags: u32,
        ) -> HInternet;
        fn WinHttpAddRequestHeaders(
            request: HInternet,
            headers: *const u16,
            headers_len: u32,
            modifiers: u32,
        ) -> i32;
        fn WinHttpSendRequest(
            request: HInternet,
            headers: *const u16,
            headers_len: u32,
            optional: *const c_void,
            optional_len: u32,
            total_len: u32,
            context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(request: HInternet, reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(
            request: HInternet,
            info_level: u32,
            name: *const u16,
            buffer: *mut c_void,
            buffer_len: *mut u32,
            index: *mut u32,
        ) -> i32;
        fn WinHttpQueryDataAvailable(request: HInternet, bytes_available: *mut u32) -> i32;
        fn WinHttpReadData(
            request: HInternet,
            buffer: *mut c_void,
            bytes_to_read: u32,
            bytes_read: *mut u32,
        ) -> i32;
        fn WinHttpCloseHandle(handle: HInternet) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ParsedUrl {
        secure: bool,
        host: String,
        port: u16,
        path: String,
    }

    fn parse_url(url: &str) -> Result<ParsedUrl, String> {
        let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(format!("Unsupported URL scheme: {url}"));
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].to_string()),
            None => (rest, "/".to_string()),
        };
        let (host, port) = match authority.rfind(':') {
            Some(i) => {
                let p = authority[i + 1..]
                    .parse::<u16>()
                    .map_err(|_| format!("Invalid port in URL: {url}"))?;
                (authority[..i].to_string(), p)
            }
            None => (authority.to_string(), if secure { 443 } else { 80 }),
        };
        if host.is_empty() {
            return Err(format!("Empty host in URL: {url}"));
        }
        Ok(ParsedUrl { secure, host, port, path })
    }

    struct Handle(HInternet);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

    pub fn request_text(
        verb: &str,
        url: &str,
        bearer: Option<&str>,
        body: Option<&str>,
        timeout_ms: i32,
    ) -> Result<String, String> {
        let parsed = parse_url(url)?;
        let agent = wide("SkyDesk/1.0");
        let session = Handle(unsafe {
            WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, ptr::null(), ptr::null(), 0)
        });
        if session.0.is_null() {
            return Err("WinHttpOpen failed.".to_string());
        }
        unsafe {
            WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms);
        }

        let host_w = wide(&parsed.host);
        let connect = Handle(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0) });
        if connect.0.is_null() {
            return Err(format!("Could not connect to {}.", parsed.host));
        }

        let verb_w = wide(verb);
        let path_w = wide(&parsed.path);
        let flags = if parsed.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let req = Handle(unsafe {
            WinHttpOpenRequest(
                connect.0,
                verb_w.as_ptr(),
                path_w.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                flags,
            )
        });
        if req.0.is_null() {
            return Err("WinHttpOpenRequest failed.".to_string());
        }

        let mut hdr = String::new();
        if body.is_some() {
            hdr.push_str("Content-Type: application/json\r\n");
        }
        if let Some(tok) = bearer {
            if !tok.is_empty() {
                hdr.push_str(&format!("Authorization: Bearer {tok}\r\n"));
            }
        }
        if !hdr.is_empty() {
            let hdr_w = wide(&hdr);
            unsafe {
                WinHttpAddRequestHeaders(
                    req.0,
                    hdr_w.as_ptr(),
                    (hdr_w.len() - 1) as u32,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                );
            }
        }

        let body_bytes = body.map(|b| b.as_bytes()).unwrap_or(&[]);
        let sent = unsafe {
            WinHttpSendRequest(
                req.0,
                ptr::null(),
                0,
                if body_bytes.is_empty() { ptr::null() } else { body_bytes.as_ptr() as *const c_void },
                body_bytes.len() as u32,
                body_bytes.len() as u32,
                0,
            )
        };
        if sent == 0 {
            return Err(format!("Request to {} failed or timed out.", parsed.host));
        }
        let received = unsafe { WinHttpReceiveResponse(req.0, ptr::null_mut()) };
        if received == 0 {
            return Err(format!("No response from {} (timed out).", parsed.host));
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut idx: u32 = 0;
        unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                &mut status as *mut u32 as *mut c_void,
                &mut status_len,
                &mut idx,
            );
        }

        let mut out = Vec::with_capacity(2048);
        loop {
            if out.len() >= MAX_RESPONSE_BYTES {
                break;
            }
            let mut avail: u32 = 0;
            if unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) } == 0 || avail == 0 {
                break;
            }
            let remaining = MAX_RESPONSE_BYTES.saturating_sub(out.len());
            let chunk = (avail.min(65536) as usize).min(remaining);
            if chunk == 0 {
                break;
            }
            let start = out.len();
            out.resize(start + chunk, 0);
            let mut read: u32 = 0;
            if unsafe {
                WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut c_void, chunk as u32, &mut read)
            } == 0
            {
                out.truncate(start);
                break;
            }
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }

        let text = String::from_utf8_lossy(&out).to_string();
        if status >= 400 {
            let snippet: String = crate::security::redact_secrets(&text).chars().take(180).collect();
            return Err(format!("HTTP {status} from {}: {snippet}", parsed.host));
        }
        Ok(text)
    }

    pub fn post_json(url: &str, bearer: Option<&str>, body: &str, timeout_ms: i32) -> Result<String, String> {
        request_text("POST", url, bearer, Some(body), timeout_ms)
    }

    pub fn get_text(url: &str, timeout_ms: i32) -> Result<String, String> {
        request_text("GET", url, None, None, timeout_ms)
    }

    /// Returns `(status_code, body)` for structured error classification (`429/401/403/5xx`).
    pub fn post_json_status(url: &str, bearer: Option<&str>, body: &str, timeout_ms: i32) -> Result<(u32, String), String> {
        map_status(post_json(url, bearer, body, timeout_ms))
    }

    pub fn get_text_status(url: &str, timeout_ms: i32) -> Result<(u32, String), String> {
        map_status(get_text(url, timeout_ms))
    }

    fn map_status(res: Result<String, String>) -> Result<(u32, String), String> {
        match res {
            Ok(b) => Ok((200, b)),
            Err(e) => {
                if let Some(rest) = e.strip_prefix("HTTP ") {
                    if let Some(code_str) = rest.split_whitespace().next() {
                        if let Ok(code) = code_str.parse::<u32>() {
                            return Ok((code, e));
                        }
                    }
                }
                Err(e)
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{get_text_status, post_json_status};

#[cfg(not(windows))]
pub fn post_json(_url: &str, _bearer: Option<&str>, _body: &str, _timeout_ms: i32) -> Result<String, String> {
    Err("Native WinHTTP is only available on Windows.".to_string())
}
