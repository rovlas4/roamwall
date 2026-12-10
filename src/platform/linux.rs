#[cfg(target_os = "linux")]
use super::PlatformBackend;
use super::normalize_mac;
#[cfg(target_os = "linux")]
use std::env;
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::process::Command;

/// Linux backend: reads `/proc/net/route` and `/proc/net/arp` for gateway MAC detection,
/// and dispatches native wallpaper setters by `$XDG_CURRENT_DESKTOP` (GNOME / KDE).
#[cfg(target_os = "linux")]
pub struct LinuxBackend;

/// Parse the default IPv4 gateway (lowest metric with `RTF_UP | RTF_GATEWAY`) from `/proc/net/route`.
pub fn parse_default_gateway_ip(route_table: &str) -> Option<String> {
    let mut best: Option<(u32, u32)> = None; // (metric, gateway_u32)

    for line in route_table.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 8 {
            continue;
        }
        let dest = cols[1];
        let gw_hex = cols[2];
        let flags = u32::from_str_radix(cols[3], 16).ok()?;
        let metric = cols[6].parse::<u32>().ok()?;

        // RTF_UP (0x1) | RTF_GATEWAY (0x2)
        if dest == "00000000" && (flags & 0x3) == 0x3 {
            let gw = u32::from_str_radix(gw_hex, 16).ok()?;
            if gw == 0 {
                continue;
            }
            if best.is_none_or(|(best_metric, _)| metric < best_metric) {
                best = Some((metric, gw));
            }
        }
    }

    let (_, gw) = best?;
    let b = gw.to_ne_bytes();
    Some(format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]))
}

/// Look up the normalized MAC address (`AA-BB-CC-DD-EE-FF`) for `gateway_ip` in `/proc/net/arp`.
pub fn parse_arp_mac(arp_table: &str, gateway_ip: &str) -> Option<String> {
    for line in arp_table.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let ip = cols[0];
        let flags = cols[2];
        let mac = cols[3];
        if ip == gateway_ip && flags != "0x0" && mac != "00:00:00:00:00:00" {
            return Some(normalize_mac(mac));
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn is_kde() -> bool {
    let de = env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase();
    de.contains("kde") || de.contains("plasma")
}

#[cfg(target_os = "linux")]
fn run_cmd(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run {program}: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("{program} exited with {}: {stderr}", out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "linux")]
impl PlatformBackend for LinuxBackend {
    fn is_home_network(&self, home_macs: &[String]) -> bool {
        if home_macs.is_empty() {
            return false;
        }
        let Ok(route_table) = fs::read_to_string("/proc/net/route") else {
            return false;
        };
        let Some(gw_ip) = parse_default_gateway_ip(&route_table) else {
            return false;
        };
        let Ok(arp_table) = fs::read_to_string("/proc/net/arp") else {
            return false;
        };
        let Some(mac) = parse_arp_mac(&arp_table, &gw_ip) else {
            return false;
        };
        home_macs.iter().any(|m| normalize_mac(m) == mac)
    }

    fn current_wallpaper(&self) -> Result<String, String> {
        if is_kde() {
            // shortcut: KDE Plasma does not provide a single-line CLI getter; return empty so next shuffle still applies cleanly.
            return Ok(String::new());
        }
        let raw = run_cmd(
            "gsettings",
            &["get", "org.gnome.desktop.background", "picture-uri-dark"],
        )?;
        let unquoted = raw.trim().trim_matches('\'');
        Ok(unquoted.strip_prefix("file://").unwrap_or(unquoted).into())
    }

    fn set_wallpaper(&self, path: &str) -> Result<(), String> {
        if is_kde() {
            run_cmd("plasma-apply-wallpaperimage", &[path])?;
            return Ok(());
        }
        let uri = format!("file://{path}");
        run_cmd(
            "gsettings",
            &["set", "org.gnome.desktop.background", "picture-uri", &uri],
        )?;
        run_cmd(
            "gsettings",
            &[
                "set",
                "org.gnome.desktop.background",
                "picture-uri-dark",
                &uri,
            ],
        )?;
        Ok(())
    }

    fn set_taskbar_autohide(&self, _autohide: bool) -> Result<(), String> {
        // shortcut: Linux panel auto-hide varies by DE/extension; left as a no-op in v0.1.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_ROUTE: &str = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth0\t00000000\t0164A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
eth0\t0064A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0
";

    const SAMPLE_ARP: &str = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.100.1    0x1         0x2         d4:00:68:a0:02:58     *        eth0
192.168.1.1      0x1         0x0         00:00:00:00:00:00     *        wlan0
";

    #[test]
    fn picks_lowest_metric_default_gateway() {
        let gw = parse_default_gateway_ip(SAMPLE_ROUTE).expect("should parse gateway");
        assert_eq!(gw, "192.168.100.1");
    }

    #[test]
    fn parses_and_normalizes_arp_mac() {
        let mac = parse_arp_mac(SAMPLE_ARP, "192.168.100.1").expect("should find MAC");
        assert_eq!(mac, "D4-00-68-A0-02-58");
        assert_eq!(parse_arp_mac(SAMPLE_ARP, "192.168.1.1"), None);
    }

    #[test]
    fn returns_none_when_no_default_route() {
        let only_local = "Iface Destination Gateway Flags RefCnt Use Metric Mask\neth0 0064A8C0 00000000 0001 0 0 100 00FFFFFF\n";
        assert_eq!(parse_default_gateway_ip(only_local), None);
    }
}
