//! Best-effort UPnP/IGD port mapping so an external peer can reach the seeder.
//!
//! A home seeder behind NAT is only reachable from the internet if the router
//! forwards the listen port. qBittorrent opens its port automatically (UPnP);
//! this module does the same for our peer/webseed ports: discover the Internet
//! Gateway Device with an SSDP `M-SEARCH`, read its WANIPConnection
//! (or WANPPPConnection) service description, and call `AddPortMapping`.
//!
//! Everything is best effort: any failure (no UPnP router, timeout, refusal)
//! returns `Err` and the caller simply leaves the port unmapped. No new
//! dependency is introduced — SSDP uses a plain UDP socket and the SOAP calls
//! go through the existing `reqwest` client.

use std::time::Duration;

/// SSDP multicast group / port for device discovery.
const SSDP_ADDR: &str = "239.255.255.250:1900";
/// Device search targets tried in order (service first, whole device as a
/// fallback for routers that only answer one of them).
const SSDP_SEARCH_TARGETS: &[&str] = &[
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
    "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
];

/// Parse an SSDP response for the `LOCATION:` header (case-insensitive).
pub fn parse_location(resp: &str) -> Option<String> {
    for line in resp.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("location:") {
            let v = rest.trim().to_string();
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

/// Extract the WAN connection service `(soapaction_prefix, control_url)` from a
/// UPnP device description. `base_url` resolves relative control URLs.
/// Returns the first WANIPConnection/WANPPPConnection service found.
pub fn extract_control_url(description: &str, base_url: &str) -> Option<(String, String)> {
    let mut search_from = 0usize;
    while let Some(rel) = description[search_from..].find("<service>") {
        let start = search_from + rel;
        let Some(rel_end) = description[start..].find("</service>") else {
            break;
        };
        let end = start + rel_end + "</service>".len();
        let block = &description[start..end];
        let Some(st) = extract_tag(block, "serviceType") else {
            search_from = end;
            continue;
        };
        if st.contains("WANIPConnection") || st.contains("WANPPPConnection") {
            if let Some(control) = extract_tag(block, "controlURL") {
                let url = if control.starts_with("http://") || control.starts_with("https://") {
                    control
                } else {
                    resolve_against_base(base_url, &control)?
                };
                let prefix: String = st
                    .split(':')
                    .take(6)
                    .collect::<Vec<_>>()
                    .join(":");
                return Some((prefix, url));
            }
        }
        search_from = end;
    }
    None
}

/// Read the value of a simple XML tag within `text` (single occurrence).
fn extract_tag(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let s = text.find(&open)? + open.len();
    let e = text[s..].find(&close)? + s;
    Some(text[s..e].trim().to_string())
}

/// Resolve a possibly-relative control URL against the device description base.
fn resolve_against_base(base: &str, control: &str) -> Option<String> {
    if control.starts_with('/') {
        let scheme_end = base.find("://")? + 3;
        let host_end = base[scheme_end..]
            .find('/')
            .map(|i| scheme_end + i)
            .unwrap_or(base.len());
        return Some(format!("{}{}", &base[..host_end], control));
    }
    Some(format!("{base}/{control}"))
}

/// Build the SOAP `AddPortMapping` envelope for a WAN connection service.
pub fn build_add_port_mapping(
    soap_prefix: &str,
    external_port: u16,
    internal_port: u16,
    internal_client: &str,
    lease: u32,
) -> String {
    format!(
        r#"<?xml version="1.0"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
 <s:Body>
  <u:AddPortMapping xmlns:u="{soap_prefix}">
   <NewRemoteHost></NewRemoteHost>
   <NewExternalPort>{external_port}</NewExternalPort>
   <NewProtocol>TCP</NewProtocol>
   <NewInternalPort>{internal_port}</NewInternalPort>
   <NewInternalClient>{internal_client}</NewInternalClient>
   <NewEnabled>1</NewEnabled>
   <NewPortMappingDescription>basalt-manager</NewPortMappingDescription>
   <NewLeaseDuration>{lease}</NewLeaseDuration>
  </u:AddPortMapping>
 </s:Body>
</s:Envelope>"#
    )
}

/// Send an SSDP `M-SEARCH` for the WAN service and return the first device
/// description LOCATION seen. `None` when the router does not answer.
async fn ssdp_discover() -> Option<String> {
    let sock = tokio::net::UdpSocket::bind("0.0.0.0:0").await.ok()?;
    for target in SSDP_SEARCH_TARGETS {
        let msg = format!(
            "M-SEARCH * HTTP/1.1\r\nHost: {SSDP_ADDR}\r\nMan: \"ssdp:discover\"\r\nST: {target}\r\nMX: 2\r\n\r\n"
        );
        if sock.send_to(msg.as_bytes(), SSDP_ADDR).await.is_err() {
            continue;
        }
        let mut buf = [0u8; 2048];
        for _ in 0..4 {
            let Ok(n) = sock.recv(&mut buf).await else {
                break;
            };
            if let Some(loc) = parse_location(&String::from_utf8_lossy(&buf[..n])) {
                return Some(loc);
            }
        }
    }
    None
}

/// Map `port` (TCP) on the router to `internal_client:port` via UPnP/IGD.
/// Returns `Ok(())` when the mapping was accepted; `Err` otherwise.
pub async fn map_tcp_port(port: u16) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    let internal_client = crate::platform::primary_lan_ip();
    if internal_client == "127.0.0.1" {
        return Err("no LAN address to map".into());
    }
    let base = ssdp_discover().await.ok_or("no UPnP device found")?;
    let desc: String = client
        .get(&base)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let (soap_prefix, control_url) =
        extract_control_url(&desc, &base).ok_or("no WAN connection service")?;
    let body = build_add_port_mapping(&soap_prefix, port, port, &internal_client, 0);
    let resp = client
        .post(&control_url)
        .header("CONTENT-TYPE", "text/xml; charset=\"utf-8\"")
        .header("SOAPACTION", format!("{soap_prefix}#AddPortMapping"))
        .body(body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("AddPortMapping HTTP {}", resp.status()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_location_reads_header() {
        let resp = "HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.1:5000/desc.xml\r\nST: x\r\n";
        assert_eq!(
            parse_location(resp).as_deref(),
            Some("http://192.168.1.1:5000/desc.xml")
        );
        assert_eq!(parse_location("HTTP/1.1 200 OK\r\n"), None);
    }

    #[test]
    fn extract_control_url_resolves_relative() {
        let desc = r#"<root><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/IPConn</controlURL></service></root>"#;
        let (prefix, url) = extract_control_url(desc, "http://192.168.1.1:5000/desc.xml").unwrap();
        assert_eq!(prefix, "urn:schemas-upnp-org:service:WANIPConnection:1");
        assert_eq!(url, "http://192.168.1.1:5000/ctl/IPConn");
    }

    #[test]
    fn build_mapping_contains_ports_and_client() {
        let xml = build_add_port_mapping(
            "urn:schemas-upnp-org:service:WANIPConnection:1",
            6881,
            6881,
            "192.168.17.224",
            0,
        );
        assert!(xml.contains("<NewExternalPort>6881</NewExternalPort>"));
        assert!(xml.contains("<NewInternalClient>192.168.17.224</NewInternalClient>"));
        assert!(xml.contains("AddPortMapping"));
    }
}