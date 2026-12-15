//! Accessibility settings of the operating system that the app follows
//! (`"auto"` in `[accessibility]`).

/// The system asks for higher contrast: "Increase contrast" on macOS,
/// a high-contrast theme on Windows, GNOME's high-contrast setting on Linux.
pub fn high_contrast() -> bool {
    imp::high_contrast()
}

#[cfg(target_os = "macos")]
mod imp {
    pub fn high_contrast() -> bool {
        defaults_flag("com.apple.universalaccess", "increaseContrast")
    }

    /// `defaults read <domain> <key>` is `1`.
    fn defaults_flag(domain: &str, key: &str) -> bool {
        std::process::Command::new("/usr/bin/defaults")
            .args(["read", domain, key])
            .output()
            .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "1")
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW};

    pub fn high_contrast() -> bool {
        let mut hc = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            dwFlags: 0,
            lpszDefaultScheme: std::ptr::null_mut(),
        };
        // SAFETY: `hc` is a properly sized HIGHCONTRASTW that outlives the call.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                hc.cbSize,
                (&mut hc as *mut HIGHCONTRASTW).cast(),
                0,
            )
        };
        ok != 0 && hc.dwFlags & HCF_HIGHCONTRASTON != 0
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    pub fn high_contrast() -> bool {
        // GNOME (and desktops that reuse its settings); elsewhere: off.
        std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.a11y.interface", "high-contrast"])
            .output()
            .is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true"
            })
    }
}
