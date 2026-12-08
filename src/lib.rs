#![forbid(unsafe_code)]
//! SigmaOS-kdump — kdump/kexec crash kernel inspection.
//!
//! Reads kexec sysfs state, parses crashkernel= from the kernel
//! cmdline, checks for captured vmcore, and recommends a
//! crashkernel reservation size based on RAM.

/// Sysfs kexec crash state.
#[derive(Debug, Clone, PartialEq)]
pub struct KexecState {
    pub loaded: bool,
    pub crash_size_bytes: u64,
    pub cma_ranges: Option<String>,
}

/// Read live kexec crash state from sysfs.
pub fn kexec_state() -> KexecState {
    let loaded = std::fs::read_to_string("/sys/kernel/kexec_crash_loaded")
        .map(|s| s.trim() == "1")
        .unwrap_or(false);
    let size = std::fs::read_to_string("/sys/kernel/kexec_crash_size")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let cma = std::fs::read_to_string("/sys/kernel/kexec_crash_cma_ranges")
        .ok()
        .map(|s| s.trim().to_string());
    KexecState {
        loaded,
        crash_size_bytes: size,
        cma_ranges: cma,
    }
}

/// Parse crashkernel= parameter from /proc/cmdline.
/// Handles: crashkernel=256M, crashkernel=512M@0x10000000,
/// crashkernel=2G-4G:256M, crashkernel=auto
#[derive(Debug, Clone, PartialEq)]
pub enum CrashKernel {
    Size {
        bytes: u64,
        offset: Option<u64>,
    },
    Range {
        range_start: u64,
        range_end: u64,
        size: u64,
    },
    Auto,
}

/// Parse a byte-size string like "256M", "512K", "1G", "64M@0x...".
fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mult) = if let Some(h) = s.strip_suffix('K').or_else(|| s.strip_suffix('k')) {
        (h, 1024u64)
    } else if let Some(h) = s.strip_suffix('M').or_else(|| s.strip_suffix('m')) {
        (h, 1024u64 * 1024)
    } else if let Some(h) = s.strip_suffix('G').or_else(|| s.strip_suffix('g')) {
        (h, 1024u64 * 1024 * 1024)
    } else {
        (s, 1)
    };
    num.trim().parse::<u64>().ok().map(|n| n * mult)
}

/// Parse crashkernel= value (without the "crashkernel=" prefix).
pub fn parse_crashkernel(value: &str) -> Option<CrashKernel> {
    let v = value.trim();
    if v == "auto" {
        return Some(CrashKernel::Auto);
    }
    // range syntax: start-end:size  e.g. "2G-4G:256M"
    if let Some((range, size)) = v.split_once(':') {
        if let Some((a, b)) = range.split_once('-') {
            let (sa, sb, ss) = (parse_size(a)?, parse_size(b)?, parse_size(size)?);
            return Some(CrashKernel::Range {
                range_start: sa,
                range_end: sb,
                size: ss,
            });
        }
        // size@offset e.g. "256M@0x10000000"
        if let Some((sz, off)) = size.split_once('@') {
            let bytes = parse_size(sz)?;
            let offset = u64::from_str_radix(off.trim_start_matches("0x"), 16)
                .or_else(|_| off.parse())
                .ok();
            return Some(CrashKernel::Size { bytes, offset });
        }
        return None;
    }
    // plain size or size@offset without colon
    if let Some((sz, off)) = v.split_once('@') {
        let bytes = parse_size(sz)?;
        let offset = u64::from_str_radix(off.trim_start_matches("0x"), 16)
            .or_else(|_| off.parse())
            .ok();
        return Some(CrashKernel::Size { bytes, offset });
    }
    parse_size(v).map(|bytes| CrashKernel::Size {
        bytes,
        offset: None,
    })
}

/// Extract crashkernel= param from a cmdline string.
pub fn cmdline_crashkernel(cmdline: &str) -> Option<CrashKernel> {
    for tok in cmdline.split_whitespace() {
        if let Some(v) = tok.strip_prefix("crashkernel=") {
            return parse_crashkernel(v);
        }
    }
    None
}

/// Live cmdline crashkernel.
pub fn live_crashkernel() -> Option<CrashKernel> {
    std::fs::read_to_string("/proc/cmdline")
        .ok()
        .and_then(|c| cmdline_crashkernel(&c))
}

/// Whether a vmcore was captured (/proc/vmcore exists & readable size).
pub fn vmcore_present() -> bool {
    std::fs::metadata("/proc/vmcore")
        .map(|m| m.len() > 0)
        .unwrap_or(false)
}

/// kdump/kexec tooling presence.
pub fn tools() -> Vec<(&'static str, bool)> {
    ["kdumpctl", "kexec", "makedumpfile", "crash", "kdumpconf"]
        .iter()
        .map(|t| (*t, which(t)))
        .collect()
}

fn which(name: &str) -> bool {
    let paths = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
    paths
        .split(':')
        .any(|d| std::path::Path::new(d).join(name).exists())
}

/// Recommended crashkernel reservation (mirrors kdump-tools heuristic).
/// Roughly: <4G RAM → 256M; 4-64G → 512M; >64G → 1G (conservative floor 256M).
pub fn recommended_size(total_ram_bytes: u64) -> u64 {
    const G: u64 = 1 << 30;
    let ram_g = total_ram_bytes / G;
    match ram_g {
        0..=4 => 256 * 1024 * 1024,
        5..=64 => 512 * 1024 * 1024,
        _ => 1024 * 1024 * 1024,
    }
}

/// Live total RAM from /proc/meminfo.
pub fn total_ram() -> Option<u64> {
    let t = std::fs::read_to_string("/proc/meminfo").ok()?;
    for l in t.lines() {
        if let Some(v) = l.strip_prefix("MemTotal:") {
            // kB
            let kb: u64 = v.trim().trim_end_matches("kB").trim().parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

/// Health verdict.
pub fn verdict(state: &KexecState, cmdline: Option<&CrashKernel>) -> &'static str {
    match (state.loaded, cmdline) {
        (true, _) => "kdump armed — crash kernel loaded",
        (false, Some(_)) => "crashkernel reserved but not loaded",
        (false, None) => "kdump not configured",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sizes() {
        assert_eq!(
            parse_crashkernel("256M"),
            Some(CrashKernel::Size {
                bytes: 256 * 1024 * 1024,
                offset: None
            })
        );
        assert_eq!(
            parse_crashkernel("512M@0x10000000"),
            Some(CrashKernel::Size {
                bytes: 512 << 20,
                offset: Some(0x10000000)
            })
        );
        assert_eq!(
            parse_crashkernel("2G-4G:256M"),
            Some(CrashKernel::Range {
                range_start: 2 << 30,
                range_end: 4 << 30,
                size: 256 << 20
            })
        );
        assert_eq!(parse_crashkernel("auto"), Some(CrashKernel::Auto));
    }

    #[test]
    fn cmdline_extract() {
        let ck = cmdline_crashkernel("BOOT_IMAGE=/vmlinuz root=/dev/sda1 crashkernel=512M quiet");
        assert!(matches!(ck, Some(CrashKernel::Size { .. })));
    }

    #[test]
    fn rec_sizes() {
        assert_eq!(recommended_size(2 << 30), 256 << 20);
        assert_eq!(recommended_size(16 << 30), 512 << 20);
        assert_eq!(recommended_size(128 << 30), 1024 << 20);
    }
}
