use serde::Serialize;
use std::path::Path;

pub const PROG_ID: &str = "PDFStudio.pdf";
const CAPS_KEY: &str = "Software\\PDF Studio\\Capabilities";

fn open_command_value(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.to_string_lossy())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenWithStatus {
    pub registered: bool,
    pub command_matches_exe: bool,
    pub in_open_with_progids: bool,
    pub in_default_apps: bool,
    pub exe_path: String,
    pub prog_id: String,
    pub current_default_prog_id: String,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;

    type Hkey = isize;
    const HKCU: Hkey = 0x80000001u32 as i32 as isize;
    const KEY_WRITE: u32 = 0x20006;
    const KEY_READ: u32 = 0x20019;
    const REG_SZ: u32 = 1;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegCreateKeyExW(hkey: Hkey, subkey: *const u16, reserved: u32, class: *mut u16, opts: u32, sam: u32, sa: *mut c_void, out: *mut Hkey, disp: *mut u32) -> i32;
        fn RegOpenKeyExW(hkey: Hkey, subkey: *const u16, opts: u32, sam: u32, out: *mut Hkey) -> i32;
        fn RegSetValueExW(hkey: Hkey, name: *const u16, reserved: u32, ty: u32, data: *const u8, cb: u32) -> i32;
        fn RegQueryValueExW(hkey: Hkey, name: *const u16, reserved: *mut u32, ty: *mut u32, data: *mut u8, cb: *mut u32) -> i32;
        fn RegDeleteValueW(hkey: Hkey, name: *const u16) -> i32;
        fn RegDeleteTreeW(hkey: Hkey, subkey: *const u16) -> i32;
        fn RegCloseKey(hkey: Hkey) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(event_id: i32, flags: u32, item1: *const c_void, item2: *const c_void);
    }

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct Key(Hkey);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0); }
        }
    }

    fn create(sub: &str) -> Result<Key, String> {
        unsafe {
            let mut h: Hkey = 0;
            let mut disp = 0u32;
            let rc = RegCreateKeyExW(HKCU, w(sub).as_ptr(), 0, ptr::null_mut(), 0, KEY_WRITE, ptr::null_mut(), &mut h, &mut disp);
            if rc != 0 { return Err(format!("RegCreateKeyExW({sub}) 失败 rc={rc}")); }
            Ok(Key(h))
        }
    }

    fn open_read(sub: &str) -> Option<Key> {
        unsafe {
            let mut h: Hkey = 0;
            if RegOpenKeyExW(HKCU, w(sub).as_ptr(), 0, KEY_READ, &mut h) != 0 { return None; }
            Some(Key(h))
        }
    }

    fn set_str(key: &Key, name: &str, val: &str) -> Result<(), String> {
        let data = w(val);
        let rc = unsafe { RegSetValueExW(key.0, w(name).as_ptr(), 0, REG_SZ, data.as_ptr() as *const u8, (data.len() * 2) as u32) };
        if rc != 0 { Err(format!("RegSetValueExW({name}) 失败 rc={rc}")) } else { Ok(()) }
    }

    fn read_str(key: &Key, name: &str) -> Option<String> {
        unsafe {
            let mut cb = 0u32;
            if RegQueryValueExW(key.0, w(name).as_ptr(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), &mut cb) != 0 || cb == 0 {
                return None;
            }
            let mut buf = vec![0u16; (cb as usize + 1) / 2];
            if RegQueryValueExW(key.0, w(name).as_ptr(), ptr::null_mut(), ptr::null_mut(), buf.as_mut_ptr() as *mut u8, &mut cb) != 0 {
                return None;
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..len]))
        }
    }

    fn has_value(sub: &str, name: &str) -> bool {
        open_read(sub).and_then(|k| read_str(&k, name)).is_some()
    }

    pub fn notify() {
        unsafe { SHChangeNotify(0x08000000, 0, ptr::null(), ptr::null()); }
    }

    pub fn register(exe: &Path) -> Result<(), String> {
        let exe_str = exe.to_string_lossy().to_string();
        let cmd = open_command_value(exe);
        let icon = format!("{exe_str},0");
        let progid_root = format!("Software\\Classes\\{PROG_ID}");
        {
            let k = create(&progid_root)?;
            set_str(&k, "", "PDF Studio")?;
            set_str(&k, "FriendlyAppName", "PDF Studio")?;
        }
        set_str(&create(&format!("{progid_root}\\DefaultIcon"))?, "", &icon)?;
        set_str(&create(&format!("{progid_root}\\shell\\open\\command"))?, "", &cmd)?;
        set_str(&create("Software\\Classes\\.pdf\\OpenWithProgids")?, PROG_ID, "")?;

        let app_root = "Software\\Classes\\Applications\\pdf-studio.exe";
        set_str(&create(app_root)?, "FriendlyAppName", "PDF Studio")?;
        set_str(&create(&format!("{app_root}\\DefaultIcon"))?, "", &icon)?;
        set_str(&create(&format!("{app_root}\\shell\\open\\command"))?, "", &cmd)?;
        set_str(&create(&format!("{app_root}\\SupportedTypes"))?, ".pdf", "application/pdf")?;

        set_str(&create(CAPS_KEY)?, "ApplicationName", "PDF Studio")?;
        set_str(&create(CAPS_KEY)?, "ApplicationDescription", "PDF Studio 轻量级专业 PDF 编辑器")?;
        set_str(&create(&format!("{CAPS_KEY}\\FileAssociations"))?, ".pdf", PROG_ID)?;
        set_str(&create("Software\\RegisteredApplications")?, "PDF Studio", CAPS_KEY)?;

        let ap = "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\pdf-studio.exe";
        set_str(&create(ap)?, "", &exe_str)?;
        set_str(&create(ap)?, "Path", &exe.parent().unwrap_or(Path::new("")).to_string_lossy())?;

        notify();
        Ok(())
    }

    pub fn unregister() -> Result<(), String> {
        unsafe {
            let _ = RegDeleteTreeW(HKCU, w(&format!("Software\\Classes\\{PROG_ID}")).as_ptr());
            let _ = RegDeleteTreeW(HKCU, w("Software\\Classes\\Applications\\pdf-studio.exe").as_ptr());
            let _ = RegDeleteTreeW(HKCU, w("Software\\PDF Studio").as_ptr());
            if has_value("Software\\Classes\\.pdf\\OpenWithProgids", PROG_ID) {
                if let Ok(k) = create("Software\\Classes\\.pdf\\OpenWithProgids") {
                    let _ = RegDeleteValueW(k.0, w(PROG_ID).as_ptr());
                }
            }
            if open_read("Software\\RegisteredApplications").and_then(|k| read_str(&k, "PDF Studio")).as_deref() == Some(CAPS_KEY) {
                if let Ok(k) = create("Software\\RegisteredApplications") {
                    let _ = RegDeleteValueW(k.0, w("PDF Studio").as_ptr());
                }
            }
            let ap = "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\pdf-studio.exe";
            if open_read(ap).and_then(|k| read_str(&k, "")).map(|v| v.to_lowercase().ends_with("pdf-studio.exe")).unwrap_or(false) {
                let _ = RegDeleteTreeW(HKCU, w(ap).as_ptr());
            }
        }
        notify();
        Ok(())
    }

    pub fn status(exe: &Path) -> OpenWithStatus {
        let cmd = open_command_value(exe);
        let actual = open_read(&format!("Software\\Classes\\{PROG_ID}\\shell\\open\\command")).and_then(|k| read_str(&k, ""));
        let in_owp = has_value("Software\\Classes\\.pdf\\OpenWithProgids", PROG_ID);
        let in_da = has_value("Software\\RegisteredApplications", "PDF Studio");
        let cur_default = open_read("Software\\Classes\\.pdf").and_then(|k| read_str(&k, "")).unwrap_or_default();
        OpenWithStatus {
            registered: in_owp && actual.is_some(),
            command_matches_exe: actual.as_deref() == Some(cmd.as_str()),
            in_open_with_progids: in_owp,
            in_default_apps: in_da,
            exe_path: exe.to_string_lossy().to_string(),
            prog_id: PROG_ID.to_string(),
            current_default_prog_id: cur_default,
        }
    }
}

pub fn register_for_exe(exe: &Path) -> Result<(), String> {
    if !exe.is_file() {
        return Err("当前可执行文件路径不存在，无法注册文件关联".into());
    }
    #[cfg(windows)]
    { imp::register(exe) }
    #[cfg(not(windows))]
    { let _ = exe; Err("Windows 文件关联注册仅支持 Windows 平台".into()) }
}

pub fn unregister_current_user() -> Result<(), String> {
    #[cfg(windows)]
    { imp::unregister() }
    #[cfg(not(windows))]
    { Ok(()) }
}

pub fn status_for_exe(exe: &Path) -> OpenWithStatus {
    #[cfg(windows)]
    { imp::status(exe) }
    #[cfg(not(windows))]
    { OpenWithStatus { registered: false, command_matches_exe: false, in_open_with_progids: false, in_default_apps: false, exe_path: exe.to_string_lossy().to_string(), prog_id: PROG_ID.into(), current_default_prog_id: String::new() } }
}

#[tauri::command]
pub fn pdf_register_open_with() -> Result<OpenWithStatus, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    register_for_exe(&exe)?;
    Ok(status_for_exe(&exe))
}

#[tauri::command]
pub fn pdf_unregister_open_with() -> Result<OpenWithStatus, String> {
    unregister_current_user()?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(status_for_exe(&exe))
}

#[tauri::command]
pub fn pdf_open_with_status() -> Result<OpenWithStatus, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(status_for_exe(&exe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_command_quotes_exe_and_file_placeholder() {
        let p = Path::new(r"C:\Program Files\PDF Studio\pdf-studio.exe");
        assert_eq!(open_command_value(p), r#""C:\Program Files\PDF Studio\pdf-studio.exe" "%1""#);
    }
}
