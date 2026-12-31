//! A long-running launcher can inherit a loopback proxy port that is no
//! longer in use. Resolve a port change before sending a request. Never
//! retry a request, fall back to direct traffic or change the environment.
use std::{env, mem::size_of, net::Ipv4Addr, ptr::null_mut};
use windows_sys::{
    core::{w, PCWSTR},
    Win32::{
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_LH, TCP_TABLE_BASIC_LISTENER,
        },
        Networking::WinSock::AF_INET,
        System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ},
    },
};

const INTERNET: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
const USER_ENV: PCWSTR = w!("Environment");

fn read_string(path: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 128];
    let mut len = size_of::<[u16; 128]>() as u32;
    // Only fixed, nul-terminated names and a bounded buffer. Ignore complex
    // settings (including expandable strings) rather than interpreting them.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            path,
            name,
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if status != 0 {
        return None;
    }
    String::from_utf16(buf.get(..(len as usize / 2).checked_sub(1)?)?).ok()
}

fn manual_proxy_enabled() -> bool {
    let mut value = 0u32;
    let mut len = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            INTERNET,
            w!("ProxyEnable"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut len,
        )
    };
    status == 0 && value == 1
}

fn local_port(proxy: &str) -> Option<u16> {
    let text = proxy.strip_prefix("http://").unwrap_or(proxy);
    let port = text.strip_prefix("127.0.0.1:")?;
    let port = port.strip_suffix('/').unwrap_or(port);
    port.parse::<u16>().ok().filter(|p| *p >= 1024)
}

fn changed_listener(old: u16, new: u16, ports: impl Iterator<Item = u16>) -> bool {
    let mut found = false;
    for port in ports {
        if port == old {
            return false;
        }
        found |= port == new;
    }
    found
}

fn port_has_moved(old: u16, new: u16) -> bool {
    // Read only IPv4 listeners, never dial either port to probe it.
    #[repr(C)]
    struct Listeners {
        count: u32,
        rows: [MIB_TCPROW_LH; 512],
    }
    // All fields of MIB_TCPROW_LH are 32-bit integers or their union.
    let mut buf: Listeners = unsafe { std::mem::zeroed() };
    let mut len = size_of::<Listeners>() as u32;
    let status = unsafe {
        GetExtendedTcpTable(
            (&mut buf as *mut Listeners).cast(),
            &mut len,
            0,
            AF_INET.into(),
            TCP_TABLE_BASIC_LISTENER,
            0,
        )
    };
    if status != 0 || buf.count as usize > buf.rows.len() {
        return false;
    }
    let ports = buf.rows[..buf.count as usize]
        .iter()
        .filter(|r| {
            matches!(
                Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()),
                Ipv4Addr::UNSPECIFIED | Ipv4Addr::LOCALHOST
            )
        })
        .map(|r| u16::from_be(r.dwLocalPort as u16));
    changed_listener(old, new, ports)
}

pub fn refreshed_proxy_url() -> Option<String> {
    let inherited = env::var("HTTPS_PROXY").ok()?;
    let old = local_port(&inherited)?;
    if env::var("HTTP_PROXY").ok()? != inherited || env::var_os("ALL_PROXY").is_some() {
        return None;
    }
    let current = read_string(USER_ENV, w!("HTTPS_PROXY"))?;
    let new = local_port(&current)?;
    if old == new
        || read_string(USER_ENV, w!("HTTP_PROXY"))? != current
        || !manual_proxy_enabled()
        || local_port(&read_string(INTERNET, w!("ProxyServer"))?)? != new
        || !port_has_moved(old, new)
    {
        return None;
    }
    Some(format!("http://127.0.0.1:{new}"))
}

pub(super) fn refreshed_https_proxy() -> Option<reqwest::Proxy> {
    let proxy = reqwest::Proxy::https(refreshed_proxy_url()?).ok()?;
    Some(proxy.no_proxy(reqwest::NoProxy::from_env()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_loopback_proxies_with_an_unambiguous_port_change() {
        assert_eq!(local_port("http://127.0.0.1:18001/"), Some(18001));
        assert_eq!(local_port("127.0.0.1:18002"), Some(18002));
        for other in [
            "http://proxy.invalid:8080",
            "https://127.0.0.1:9000",
            "http://user@127.0.0.1:9000",
            "127.0.0.1:8000/path",
            "127.0.0.1:9",
        ] {
            assert_eq!(local_port(other), None);
        }
        assert!(changed_listener(18001, 18002, [18002, 8000].into_iter()));
        assert!(!changed_listener(18001, 18002, [18002, 18001].into_iter()));
        assert!(!changed_listener(18001, 18002, [8000].into_iter()));
    }
}
