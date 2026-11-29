//! Decoding the output of Windows console tools.
//!
//! `where.exe` and friends write paths in the system OEM code page (936/GBK
//! on a Simplified Chinese system, not UTF-8). Decoding that as UTF-8 turns
//! `C:\Users\<中文名>` into replacement characters, so the path no longer
//! names a real file and a correctly installed CLI looks missing.
//!
//! The system is asked for the code page rather than guessing it.

/// Decodes bytes a console tool wrote, using the OEM code page.
/// Non-Windows targets and invalid input fall back to lossy UTF-8.
#[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
pub fn decode_console_output(bytes: &[u8]) -> String {
    #[cfg(target_os = "windows")]
    {
        if let Ok(text) = decode_with_code_page(bytes, CP_OEMCP) {
            return text;
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(target_os = "windows")]
mod win {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP};

    pub const OEMCP: u32 = CP_OEMCP;

    /// True when the code page is single-byte, i.e. has no lead bytes, so
    /// each byte maps to one character and nothing can be mis-split.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_single_byte(code_page: u32) -> bool {
        use windows_sys::Win32::Globalization::{GetCPInfo, CPINFO};

        let mut info: CPINFO = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetCPInfo(code_page, &mut info) };
        if ok == 0 {
            return false;
        }
        // LeadByte is a zero-terminated list; an empty list means no lead bytes.
        info.LeadByte[0] == 0
    }

    pub fn to_utf16(code_page: u32, bytes: &[u8]) -> Option<Vec<u16>> {
        if bytes.is_empty() {
            return Some(Vec::new());
        }
        let needed = unsafe {
            MultiByteToWideChar(
                code_page,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                std::ptr::null_mut(),
                0,
            )
        };
        if needed <= 0 {
            return None;
        }
        let mut out = vec![0u16; needed as usize];
        let written = unsafe {
            MultiByteToWideChar(
                code_page,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if written != needed {
            return None;
        }
        Some(out)
    }
}

#[cfg(target_os = "windows")]
const CP_OEMCP: u32 = win::OEMCP;

#[cfg(target_os = "windows")]
fn decode_with_code_page(bytes: &[u8], code_page: u32) -> Result<String, ()> {
    let utf16 = win::to_utf16(code_page, bytes).ok_or(())?;
    String::from_utf16(&utf16).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_ascii_survives() {
        assert_eq!(
            decode_console_output(b"C:\\nvm4w\\nodejs\\codex.cmd"),
            "C:\\nvm4w\\nodejs\\codex.cmd"
        );
    }

    #[test]
    fn empty_output_is_empty() {
        assert_eq!(decode_console_output(b""), "");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn decodes_a_gbk_path_from_a_chinese_system() {
        // `C:\Users\常清\.local\bin\claude.exe` encoded in GBK (cp936), which is
        // what `where.exe` prints on a Simplified Chinese Windows.
        let gbk: &[u8] = b"C:\\Users\\\xb3\xa3\xc7\xe5\\.local\\bin\\claude.exe";
        // Only meaningful when the running system's OEM code page is 936.
        if win::is_single_byte(CP_OEMCP) {
            return; // not a DBCS code page here; the GBK sample does not apply
        }
        assert_eq!(
            decode_console_output(gbk),
            "C:\\Users\\常清\\.local\\bin\\claude.exe"
        );
    }

    #[test]
    fn invalid_bytes_do_not_panic() {
        let out = decode_console_output(&[0xff, 0xfe, 0xfd]);
        assert!(!out.is_empty());
    }
}
