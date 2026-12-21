use crate::util::to_wide;
use anyhow::{anyhow, Result};
use std::fs::File;
use std::io::Write;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

/// Zero-dependency native Windows HTTPS GET client via OS `winhttp.dll`.
/// Automatically respects Windows system proxy & TLS root store with 0 KB binary overhead.
pub fn http_get_text(url: &str, bearer_token: Option<&str>) -> Result<String> {
    let extra = bearer_token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    http_get_with_headers(url, &extra, 8_000)
}

pub fn http_get_with_headers(url: &str, extra_headers: &str, timeout_ms: i32) -> Result<String> {
    let (status, bytes) = http_get_raw(url, extra_headers, timeout_ms, 2 * 1024 * 1024)?;
    if !(200..300).contains(&status) {
        return Err(anyhow!("HTTP {status}"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn http_get_bytes(url: &str, timeout_ms: i32) -> Result<Vec<u8>> {
    let (status, bytes) = http_get_raw(url, "", timeout_ms, 4 * 1024 * 1024)?;
    if !(200..300).contains(&status) {
        return Err(anyhow!("HTTP {status}"));
    }
    Ok(bytes)
}

pub fn http_download_to_file(
    url: &str,
    dest: &Path,
    extra_headers: &str,
    timeout_ms: i32,
) -> Result<u64> {
    let (status, bytes) = http_get_raw(url, extra_headers, timeout_ms, 128 * 1024 * 1024)?;
    if !(200..300).contains(&status) {
        return Err(anyhow!("下载失败 HTTP {status}"));
    }
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = dest.with_extension("part");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.flush()?;
    }
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    std::fs::rename(&tmp, dest)?;
    Ok(bytes.len() as u64)
}

fn http_get_raw(
    url: &str,
    extra_headers: &str,
    timeout_ms: i32,
    max_bytes: usize,
) -> Result<(u32, Vec<u8>)> {
    let w_url = to_wide(url);
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: windows::core::PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: windows::core::PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        ..Default::default()
    };

    unsafe {
        WinHttpCrackUrl(&w_url[..w_url.len() - 1], 0, &mut comps)
            .map_err(|e| anyhow!("URL 解析失败: {e}"))?;

        let host = String::from_utf16_lossy(&host_buf[..comps.dwHostNameLength as usize]);
        let path = String::from_utf16_lossy(&path_buf[..comps.dwUrlPathLength as usize]);
        let is_https = comps.nScheme
            == windows::Win32::Networking::WinHttp::WINHTTP_INTERNET_SCHEME(2);

        let ua = to_wide("MacDesk-Updater/1.3 (Windows; PureRust)");
        let h_session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_session.is_null() {
            return Err(anyhow!("WinHttpOpen failed"));
        }
        let _ = WinHttpSetTimeouts(h_session, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let w_host = to_wide(&host);
        let h_conn = WinHttpConnect(h_session, PCWSTR(w_host.as_ptr()), comps.nPort, 0);
        if h_conn.is_null() {
            let _ = WinHttpCloseHandle(h_session);
            return Err(anyhow!("WinHttpConnect failed"));
        }

        let w_verb = to_wide("GET");
        let w_path = to_wide(if path.is_empty() { "/" } else { &path });
        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            windows::Win32::Networking::WinHttp::WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let h_req = WinHttpOpenRequest(
            h_conn,
            PCWSTR(w_verb.as_ptr()),
            PCWSTR(w_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if h_req.is_null() {
            let _ = WinHttpCloseHandle(h_conn);
            let _ = WinHttpCloseHandle(h_session);
            return Err(anyhow!("WinHttpOpenRequest failed"));
        }

        let headers_wide = if extra_headers.is_empty() {
            None
        } else {
            Some(to_wide(extra_headers))
        };
        let send_ok = if let Some(ref hw) = headers_wide {
            WinHttpSendRequest(h_req, Some(&hw[..hw.len() - 1]), None, 0, 0, 0).is_ok()
        } else {
            WinHttpSendRequest(h_req, None, None, 0, 0, 0).is_ok()
        };

        let mut status_code = 0u32;
        let mut body = Vec::new();
        if send_ok && WinHttpReceiveResponse(h_req, std::ptr::null_mut()).is_ok() {
            let mut sz = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                h_req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status_code as *mut u32 as *mut _),
                &mut sz,
                std::ptr::null_mut(),
            );
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(h_req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let mut chunk = vec![0u8; avail.min(65536) as usize];
                let mut read = 0u32;
                if WinHttpReadData(
                    h_req,
                    chunk.as_mut_ptr() as *mut _,
                    chunk.len() as u32,
                    &mut read,
                )
                .is_err()
                    || read == 0
                {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
                if body.len() >= max_bytes {
                    break;
                }
            }
        }

        let _ = WinHttpCloseHandle(h_req);
        let _ = WinHttpCloseHandle(h_conn);
        let _ = WinHttpCloseHandle(h_session);

        if !send_ok || status_code == 0 {
            return Err(anyhow!("连接失败或超时，可尝试切换国内镜像加速后重试"));
        }
        Ok((status_code, body))
    }
}
