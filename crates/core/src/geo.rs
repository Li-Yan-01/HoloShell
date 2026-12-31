//! Places this computer and the saved hosts on the map from their IP addresses.
//!
//! Split-tunnel proxies are common: they send Chinese sites directly and the
//! rest through an exit abroad. A foreign "what is my IP" service would then
//! report the exit, so the address is asked from China-hosted services first,
//! and only its coordinates are looked up elsewhere.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// China-hosted, tried in order. The first answers with the bare address, the
/// second with JSON; either may be briefly unavailable.
const ADDRESS_URLS: [&str; 2] = ["https://ip.3322.net", "https://myip.ipip.net/json"];
const LOOKUP_URL: &str = "https://ipwho.is/";
const LOOKUP_QUERY: &str = "?lang=zh-CN&fields=success,message,ip,city,country,latitude,longitude";
/// Asked only when the local resolver answers with a proxy's placeholder.
const DNS_URL: &str = "https://dns.alidns.com/resolve?type=A&name=";
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicLocation {
    pub ip: String,
    /// False when only the foreign service answered, which behind a proxy
    /// reports the proxy's exit.
    pub direct: bool,
    pub city: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

#[derive(Deserialize)]
struct AddressReply {
    data: Address,
}

#[derive(Deserialize)]
struct Address {
    ip: String,
}

#[derive(Debug, Deserialize)]
struct Lookup {
    success: bool,
    message: Option<String>,
    ip: Option<String>,
    city: Option<String>,
    country: Option<String>,
    latitude: Option<f64>,
    longitude: Option<f64>,
}

fn failed(reason: impl std::fmt::Display) -> Error {
    Error::Other(format!("定位失败：{reason}"))
}

/// Reads either a bare address or `{"data":{"ip":...}}`. The result is a parsed
/// address, so nothing else from the reply can end up in the lookup URL.
fn parse_address(body: &[u8]) -> Option<IpAddr> {
    let text = std::str::from_utf8(body).ok()?.trim();
    if let Ok(ip) = text.parse() {
        return Some(ip);
    }
    let reply: AddressReply = serde_json::from_str(text).ok()?;
    reply.data.ip.parse().ok()
}

fn parse_lookup(body: &[u8]) -> Result<Lookup> {
    let lookup: Lookup = serde_json::from_slice(body)?;
    if !lookup.success {
        return Err(failed(lookup.message.as_deref().unwrap_or("服务拒绝请求")));
    }
    Ok(lookup)
}

fn combine(address: Option<IpAddr>, lookup: Result<Lookup>) -> Result<PublicLocation> {
    let direct = address.is_some();
    let (ip, lookup) = match (address, lookup) {
        // The address alone is still worth showing if the lookup failed.
        (Some(ip), lookup) => (ip.to_string(), lookup.ok()),
        (None, Ok(lookup)) => {
            let ip = lookup.ip.clone().ok_or_else(|| failed("没有返回 IP"))?;
            (ip, Some(lookup))
        }
        (None, Err(error)) => return Err(error),
    };
    Ok(PublicLocation {
        ip,
        direct,
        city: lookup.as_ref().and_then(|l| l.city.clone()),
        lat: lookup.as_ref().and_then(|l| l.latitude),
        lon: lookup.as_ref().and_then(|l| l.longitude),
    })
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let response = client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?;
    Ok(response.bytes().await.map_err(failed)?.to_vec())
}

fn client() -> Result<reqwest::Client> {
    // rustls is built without a default set of algorithms. An error means one is already set.
    // It marks ring's set as deprecated for having no post-quantum key exchange. What goes
    // over these connections is an address lookup and the list of releases, and the other
    // set, aws-lc, is a second cryptography library of a few megabytes.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    // System HTTP proxies are skipped because SSH connections skip them too.
    reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .timeout(TIMEOUT)
        .user_agent("HoloShell")
        .build()
        .map_err(failed)
}

pub async fn locate() -> Result<PublicLocation> {
    let client = client()?;
    let mut address = None;
    for url in ADDRESS_URLS {
        address = fetch(&client, url)
            .await
            .ok()
            .and_then(|body| parse_address(&body));
        if address.is_some() {
            break;
        }
    }
    let ip = address.map(|ip| ip.to_string()).unwrap_or_default();
    let lookup = fetch(&client, &format!("{LOOKUP_URL}{ip}{LOOKUP_QUERY}"))
        .await
        .and_then(|body| parse_lookup(&body));
    combine(address, lookup)
}

#[derive(Debug, PartialEq)]
pub enum HostPlace {
    /// A private address: the server is on this network.
    Lan,
    City {
        name: String,
        lat: f64,
        lon: f64,
    },
    /// The address cannot be placed on a map.
    Unknown,
}

#[derive(Debug, PartialEq)]
enum Kind {
    Public,
    Lan,
    /// 198.18.0.0/15, which proxies hand out instead of real DNS answers.
    Placeholder,
    Other,
}

fn classify(ip: IpAddr) -> Kind {
    match ip.to_canonical() {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local() {
                Kind::Lan
            } else if v6.is_unspecified() || v6.is_multicast() {
                Kind::Other
            } else {
                Kind::Public
            }
        }
    }
}

fn classify_v4(ip: Ipv4Addr) -> Kind {
    let [a, b, ..] = ip.octets();
    if ip.is_private() || ip.is_loopback() || ip.is_link_local() {
        Kind::Lan
    } else if a == 198 && (b == 18 || b == 19) {
        Kind::Placeholder
    } else if ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        // Carrier-grade NAT, also used by overlay networks: location unknown.
        || (a == 100 && (64..128).contains(&b))
    {
        Kind::Other
    } else {
        Kind::Public
    }
}

#[derive(Deserialize)]
struct DnsReply {
    #[serde(rename = "Answer", default)]
    answer: Vec<DnsRecord>,
}

#[derive(Deserialize)]
struct DnsRecord {
    data: String,
}

fn parse_dns(body: &[u8]) -> Option<IpAddr> {
    let reply: DnsReply = serde_json::from_slice(body).ok()?;
    // CNAME records are names and fail to parse, which skips them.
    reply.answer.iter().find_map(|r| r.data.parse().ok())
}

async fn resolve(client: &reqwest::Client, address: &str) -> Result<IpAddr> {
    let address = address.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = address.parse() {
        return Ok(ip);
    }
    let ip = tokio::net::lookup_host((address, 0))
        .await?
        .map(|socket| socket.ip())
        .next()
        .ok_or_else(|| failed("无法解析域名"))?;
    // Only plain host names are put into the DNS query URL.
    let plain = address
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
    if classify(ip) != Kind::Placeholder || !plain {
        return Ok(ip);
    }
    let body = fetch(client, &format!("{DNS_URL}{address}")).await?;
    parse_dns(&body).ok_or_else(|| failed("无法解析域名"))
}

fn place(lookup: Lookup) -> HostPlace {
    let name = lookup
        .city
        .filter(|c| !c.is_empty())
        .or(lookup.country)
        .filter(|c| !c.is_empty());
    match (name, lookup.latitude, lookup.longitude) {
        (Some(name), Some(lat), Some(lon)) => HostPlace::City { name, lat, lon },
        _ => HostPlace::Unknown,
    }
}

/// Where the server at `address` (an IP or a host name) is. An error means the
/// question could not be asked and is worth trying again later.
pub async fn locate_host(address: &str) -> Result<HostPlace> {
    let client = client()?;
    let ip = resolve(&client, address).await?;
    match classify(ip) {
        Kind::Lan => Ok(HostPlace::Lan),
        Kind::Public => {
            let body = fetch(&client, &format!("{LOOKUP_URL}{ip}{LOOKUP_QUERY}")).await?;
            Ok(place(parse_lookup(&body)?))
        }
        Kind::Placeholder | Kind::Other => Ok(HostPlace::Unknown),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOKUP: &str =
        r#"{"success":true,"ip":"198.51.100.9","city":"台北","latitude":25.0,"longitude":121.5}"#;

    #[test]
    fn reads_both_address_formats() {
        let expected: IpAddr = "203.0.113.7".parse().unwrap();
        assert_eq!(parse_address(b"203.0.113.7\n"), Some(expected));
        let json = r#"{"ret":"ok","data":{"ip":"203.0.113.7","location":["中国"]}}"#;
        assert_eq!(parse_address(json.as_bytes()), Some(expected));
    }

    #[test]
    fn rejects_a_reply_that_is_not_an_address() {
        assert_eq!(parse_address(br#"{"data":{"ip":"../evil?x=1"}}"#), None);
        assert_eq!(parse_address(b"<html>blocked</html>"), None);
    }

    #[test]
    fn direct_address_wins_over_the_lookup_exit() {
        let address = parse_address(b"203.0.113.7");
        let location = combine(address, parse_lookup(LOOKUP.as_bytes())).unwrap();
        assert_eq!(location.ip, "203.0.113.7");
        assert!(location.direct);
    }

    #[test]
    fn marks_the_fallback_as_not_direct() {
        let location = combine(None, parse_lookup(LOOKUP.as_bytes())).unwrap();
        assert_eq!(location.ip, "198.51.100.9");
        assert!(!location.direct);
    }

    #[test]
    fn sorts_addresses_by_whether_they_can_be_looked_up() {
        let kind = |ip: &str| classify(ip.parse().unwrap());
        assert_eq!(kind("223.5.5.5"), Kind::Public);
        assert_eq!(kind("192.168.1.10"), Kind::Lan);
        assert_eq!(kind("::1"), Kind::Lan);
        assert_eq!(kind("::ffff:10.0.0.1"), Kind::Lan);
        assert_eq!(kind("198.18.0.55"), Kind::Placeholder);
        assert_eq!(kind("100.64.0.1"), Kind::Other);
    }

    #[test]
    fn reads_the_address_behind_cname_records() {
        let body = br#"{"Answer":[{"data":"a.example.com."},{"data":"203.0.113.7"}]}"#;
        assert_eq!(parse_dns(body), Some("203.0.113.7".parse().unwrap()));
    }

    #[test]
    fn places_a_host_by_city_or_else_country() {
        let lookup = parse_lookup(
            br#"{"success":true,"city":"","country":"X","latitude":1.0,"longitude":2.0}"#,
        )
        .unwrap();
        let expected = HostPlace::City {
            name: "X".into(),
            lat: 1.0,
            lon: 2.0,
        };
        assert_eq!(place(lookup), expected);
    }

    /// Uses public DNS servers as stand-ins for real hosts.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn locates_hosts() {
        for address in ["223.5.5.5", "dns.alidns.com", "127.0.0.1"] {
            println!("{address}: {:?}", locate_host(address).await.unwrap());
        }
    }

    #[test]
    fn keeps_the_address_when_the_lookup_fails() {
        let refused = parse_lookup(br#"{"success":false,"message":"rate limited"}"#);
        let location = combine(parse_address(b"203.0.113.7"), refused).unwrap();
        assert_eq!(location.ip, "203.0.113.7");
        assert_eq!(location.lat, None);
    }

    /// Uses the real services: `cargo test -- --ignored locates_this_computer`.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn locates_this_computer() {
        let location = locate().await.unwrap();
        println!("{location:?}");
        assert!(location.direct);
    }
}
