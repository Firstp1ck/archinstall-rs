//! Rules for the manual network fields. The popups check each field as it is entered and the
//! install gate checks the whole interface list again, so a configuration that did not come
//! through the popups is held to the same rules.
//!
//! Addresses and gateways are IPv4: the static form writes one `Address=` and one `Gateway=`
//! line per interface. DNS servers may be IPv4 or IPv6, since `DNS=` takes either.

use std::net::{IpAddr, Ipv4Addr};

use crate::core::types::{NetworkConfigMode, NetworkInterfaceConfig};

/// Parses `a.b.c.d/prefix` (prefix 1 to 32) for a host address on the interface.
pub fn parse_ipv4_cidr(value: &str) -> Result<(Ipv4Addr, u8), String> {
    let usage = "Use an IPv4 address with its prefix length, like 192.168.1.10/24.";
    let Some((addr, prefix)) = value.trim().split_once('/') else {
        return Err(format!("'{value}' has no prefix length. {usage}"));
    };
    let addr: Ipv4Addr = addr
        .parse()
        .map_err(|_| format!("'{value}' is not an IPv4 address. {usage}"))?;
    let prefix: u8 = match prefix.parse() {
        Ok(p @ 1..=32) => p,
        _ => {
            return Err(format!(
                "'{value}' needs a prefix length from 1 to 32. {usage}"
            ));
        }
    };
    if addr.is_unspecified() || addr.is_loopback() || addr.is_multicast() || addr.is_broadcast() {
        return Err(format!("{addr} cannot be an interface address. {usage}"));
    }
    if prefix <= 30 {
        let host_bits = u32::MAX >> prefix;
        let host = u32::from(addr) & host_bits;
        if host == 0 || host == host_bits {
            return Err(format!(
                "{addr} is the network or broadcast address of /{prefix}. {usage}"
            ));
        }
    }
    Ok((addr, prefix))
}

/// Checks an optional gateway against the interface address: it must be an IPv4 host in
/// the same subnet, so networkd can reach it without extra routes.
pub fn gateway_error(gateway: &str, address: Ipv4Addr, prefix: u8) -> Option<String> {
    let gateway = gateway.trim();
    if gateway.is_empty() {
        return None;
    }
    let Ok(gw) = gateway.parse::<Ipv4Addr>() else {
        return Some(format!(
            "'{gateway}' is not an IPv4 address. Use a router address like 192.168.1.1."
        ));
    };
    let mask = u32::MAX
        .checked_shl(32 - u32::from(prefix.min(32)))
        .unwrap_or(0);
    if gw == address {
        return Some(format!("The gateway {gw} is the interface's own address."));
    }
    if u32::from(gw) & mask != u32::from(address) & mask {
        return Some(format!(
            "The gateway {gw} is outside {address}/{prefix}. Use a router in that subnet."
        ));
    }
    None
}

/// Parses DNS servers separated by commas or spaces. Empty input means none.
pub fn parse_dns_list(value: &str) -> Result<Vec<IpAddr>, String> {
    value
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<IpAddr>().map_err(|_| {
                format!(
                    "'{s}' is not an IP address. Separate several servers with commas, \
                     like 1.1.1.1, 9.9.9.9."
                )
            })
        })
        .collect()
}

/// A Linux interface name: 1 to 15 characters of letters, digits, `_`, `.` and `-`, and not
/// `.` or `..`. The name becomes part of a networkd file name.
pub fn interface_name_error(name: &str) -> Option<String> {
    let valid = (1..=15).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    (!valid).then(|| format!("'{name}' is not a valid interface name."))
}

/// The first problem with the manual interface list, for the install gate.
pub fn manual_configs_error(configs: &[NetworkInterfaceConfig]) -> Option<String> {
    if configs.is_empty() {
        return Some(
            "Network: Manual mode has no interface. Add one under Network configuration, or \
             choose another mode."
                .into(),
        );
    }
    for (i, config) in configs.iter().enumerate() {
        let name = &config.interface;
        if let Some(e) = interface_name_error(name) {
            return Some(format!("Network: {e}"));
        }
        if configs[..i].iter().any(|c| &c.interface == name) {
            return Some(format!(
                "Network: interface {name} is configured more than once."
            ));
        }
        if !matches!(config.mode, NetworkConfigMode::Static) {
            continue;
        }
        let Some(cidr) = config.ip_cidr.as_deref() else {
            return Some(format!("Network: interface {name} has no static address."));
        };
        let (address, prefix) = match parse_ipv4_cidr(cidr) {
            Ok(parsed) => parsed,
            Err(e) => return Some(format!("Network: interface {name}: {e}")),
        };
        if let Some(e) = config
            .gateway
            .as_deref()
            .and_then(|gw| gateway_error(gw, address, prefix))
        {
            return Some(format!("Network: interface {name}: {e}"));
        }
        if let Some(Err(e)) = config.dns.as_deref().map(parse_dns_list) {
            return Some(format!("Network: interface {name}: {e}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_with_zero_octets_are_accepted() {
        assert_eq!(
            parse_ipv4_cidr("10.0.0.2/8"),
            Ok(("10.0.0.2".parse().unwrap(), 8))
        );
        assert!(parse_ipv4_cidr("1.0.0.1/24").is_ok());
        assert!(parse_ipv4_cidr("192.168.0.1/32").is_ok());
        assert!(parse_ipv4_cidr("10.0.0.0/31").is_ok());
    }

    #[test]
    fn unusable_addresses_are_rejected() {
        for bad in [
            "10.0.0.2",
            "10.0.0.2/0",
            "10.0.0.2/33",
            "10.0.0.256/24",
            "010.0.0.2/24",
            "0.0.0.0/24",
            "127.0.0.1/8",
            "224.0.0.1/24",
            "192.168.1.0/24",
            "192.168.1.255/24",
            "fe80::1/64",
            "",
        ] {
            assert!(parse_ipv4_cidr(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn the_gateway_must_be_another_host_in_the_subnet() {
        let addr: Ipv4Addr = "10.0.0.2".parse().unwrap();
        assert_eq!(gateway_error("", addr, 24), None);
        assert_eq!(gateway_error("10.0.0.1", addr, 24), None);
        assert!(gateway_error("10.0.1.1", addr, 24).is_some());
        assert!(gateway_error("10.0.0.2", addr, 24).is_some());
        assert!(gateway_error("router", addr, 24).is_some());
    }

    #[test]
    fn dns_takes_several_servers_of_either_family() {
        let servers = parse_dns_list("1.1.1.1, 9.9.9.9 2606:4700:4700::1111").unwrap();
        assert_eq!(servers.len(), 3);
        assert_eq!(parse_dns_list("  ").unwrap(), Vec::<IpAddr>::new());
        assert!(parse_dns_list("1.1.1.1;9.9.9.9").is_err());
    }

    fn static_config(interface: &str, cidr: &str) -> NetworkInterfaceConfig {
        NetworkInterfaceConfig {
            interface: interface.into(),
            mode: NetworkConfigMode::Static,
            ip_cidr: Some(cidr.into()),
            gateway: Some("10.0.0.1".into()),
            dns: Some("1.1.1.1,9.9.9.9".into()),
        }
    }

    #[test]
    fn interface_names_cannot_leave_the_network_directory() {
        assert_eq!(interface_name_error("enp0s31f6"), None);
        assert_eq!(interface_name_error("wlan0.100"), None);
        for bad in ["", ".", "..", "../etc", "a b", "averyveryverylong0"] {
            assert!(interface_name_error(bad).is_some(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn the_gate_needs_a_usable_interface_list() {
        assert!(manual_configs_error(&[]).is_some());
        assert_eq!(
            manual_configs_error(&[static_config("eth0", "10.0.0.2/24")]),
            None
        );
        let twice = [
            static_config("eth0", "10.0.0.2/24"),
            static_config("eth0", "10.0.0.3/24"),
        ];
        assert!(
            manual_configs_error(&twice)
                .unwrap()
                .contains("more than once")
        );
        let mut off_subnet = static_config("eth0", "10.0.0.2/24");
        off_subnet.gateway = Some("192.168.1.1".into());
        assert!(
            manual_configs_error(&[off_subnet])
                .unwrap()
                .contains("outside")
        );
    }
}
