//! Export selected fields only. Never include node names, media titles or logs.
use serde_json::Value;
use std::fmt::Write;

pub fn support_report(snapshot: &Value, user: &str, host: &str) -> String {
    support_report_with_home(snapshot, user, host, "")
}

pub fn support_report_with_home(snapshot: &Value, user: &str, host: &str, home: &str) -> String {
    let safe =
        |value: &Value| redact_with_home(value.as_str().unwrap_or("unknown"), user, host, home);
    let mut text = String::from("Advanced Audio Control support report\n");
    let _ = writeln!(
        text,
        "Generated: {}\n\nVersions",
        safe(&snapshot["generatedAt"])
    );
    for (key, label) in [
        ("plugin", "Advanced Audio Control"),
        ("pipewire", "PipeWire"),
        ("wireplumber", "WirePlumber"),
    ] {
        let _ = writeln!(text, "  {label}: {}", safe(&snapshot["versions"][key]));
    }
    let graph = &snapshot["graph"];
    let _ = writeln!(
        text,
        "\nGraph\n  Health: {}\n  Rate / quantum ({}): {} Hz / {}\n  Scheduling latency: {} ms\n  Peak DSP load: {}\n  XRUNs/errors: {}",
        if snapshot["healthy"] == true {
            "healthy"
        } else {
            "attention required"
        },
        safe(&graph["source"]),
        graph["rate"].as_u64().unwrap_or(0),
        graph["quantum"].as_u64().unwrap_or(0),
        graph["latencyMs"].as_f64().unwrap_or(0.0),
        graph["loadPercent"]
            .as_f64()
            .filter(|v| *v >= 0.0)
            .map(|v| format!("{v:.1}%"))
            .unwrap_or("idle/unavailable".into()),
        graph["errors"].as_u64().unwrap_or(0)
    );
    text.push_str("\nServices\n");
    for service in snapshot["services"].as_array().into_iter().flatten() {
        let _ = writeln!(
            text,
            "  {}: {}/{} (restarts {})",
            safe(&service["label"]),
            safe(&service["activeState"]),
            safe(&service["subState"]),
            service["restarts"].as_u64().unwrap_or(0)
        );
    }
    text.push_str("\nDevices\n");
    for device in snapshot["devices"].as_array().into_iter().flatten() {
        let output = device["direction"] == "output";
        let name = device["name"].as_str().unwrap_or("");
        let label = device["label"].as_str().unwrap_or("");
        let label = if label.is_empty() || (!name.is_empty() && label.contains(name)) {
            if output {
                "Unnamed output device"
            } else {
                "Unnamed input device"
            }
        } else {
            label
        };
        let _ = write!(
            text,
            "  {}{}: {} · {} · {}",
            if output { "Output" } else { "Input" },
            if device["default"] == true {
                " [default]"
            } else {
                ""
            },
            redact_with_home(label, user, host, home),
            safe(&device["format"]),
            safe(&device["channelMap"])
        );
        for field in ["profile", "codec"] {
            if device[field].as_str().is_some_and(|v| !v.is_empty()) {
                let _ = write!(text, " · {}", safe(&device[field]));
            }
        }
        text.push('\n');
    }
    text.push_str("\nActive routes\n");
    for route in snapshot["routes"].as_array().into_iter().flatten() {
        let labels = route["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .map(&safe)
            .collect::<Vec<_>>();
        let _ = writeln!(
            text,
            "  {}: {}",
            safe(&route["direction"]),
            labels.join(" -> ")
        );
    }
    text.push_str("\nWarnings\n");
    for warning in snapshot["warnings"].as_array().into_iter().flatten() {
        let _ = writeln!(text, "  {}", safe(warning));
    }
    text.push_str("\nThis report omits logs, configuration files and internal device identifiers. Usernames, hostnames and hardware addresses are redacted.\n");
    text
}

fn replace_case_insensitive(text: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return text.to_owned();
    }
    let needle_lower: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle_lower.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut offset = 0;
    while offset < text.len() {
        let mut matched_end = None;
        let mut matched = 0;
        for (rel, ch) in text[offset..].char_indices() {
            let mut ok = true;
            for lc in ch.to_lowercase() {
                if needle_lower.get(matched) != Some(&lc) {
                    ok = false;
                    break;
                }
                matched += 1;
            }
            if !ok {
                break;
            }
            if matched == needle_lower.len() {
                matched_end = Some(offset + rel + ch.len_utf8());
                break;
            }
        }
        if let Some(end) = matched_end {
            out.push_str(replacement);
            offset = end;
        } else {
            let ch = text[offset..].chars().next().unwrap();
            out.push(ch);
            offset += ch.len_utf8();
        }
    }
    out
}

fn redact_home_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut offset = 0;
    while offset < text.len() {
        let rest = &text[offset..];
        let prefix_len = if rest.len() >= 6 && rest[..6].eq_ignore_ascii_case("/home/") {
            Some(6)
        } else if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case("/users/") {
            Some(7)
        } else {
            None
        };
        if let Some(prefix_len) = prefix_len {
            let after = &rest[prefix_len..];
            let seg_len = after
                .bytes()
                .take_while(|b| {
                    !b.is_ascii_whitespace()
                        && !matches!(b, b'/' | b':' | b'"' | b'\'' | b')' | b']' | b',')
                })
                .count();
            if seg_len > 0 {
                out.push_str("[redacted-path]");
                offset += prefix_len + seg_len;
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        offset += ch.len_utf8();
    }
    out
}

fn match_uuid(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 36 {
        return None;
    }
    let sep = bytes[8];
    if !matches!(sep, b'-' | b'_') {
        return None;
    }
    for (i, &b) in bytes[..36].iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b != sep {
                return None;
            }
        } else if !b.is_ascii_hexdigit() {
            return None;
        }
    }
    if bytes.get(36).is_some_and(u8::is_ascii_hexdigit) {
        return None;
    }
    Some(36)
}

fn match_separated_hex(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 17 || !bytes[0].is_ascii_hexdigit() || !bytes[1].is_ascii_hexdigit() {
        return None;
    }
    let mut pairs = 1usize;
    let mut pos = 2usize;
    while pos + 2 < bytes.len()
        && matches!(bytes[pos], b':' | b'_' | b'-')
        && bytes[pos + 1].is_ascii_hexdigit()
        && bytes[pos + 2].is_ascii_hexdigit()
        && !bytes.get(pos + 3).is_some_and(u8::is_ascii_hexdigit)
    {
        pairs += 1;
        pos += 3;
    }
    if pairs >= 6 { Some(pos) } else { None }
}

fn match_compact_hex(bytes: &[u8]) -> Option<usize> {
    let len = bytes.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    if len >= 12 && !bytes.get(len).is_some_and(u8::is_ascii_alphabetic) {
        Some(len)
    } else {
        None
    }
}

fn match_ipv4(bytes: &[u8]) -> Option<usize> {
    let mut pos = 0usize;
    for octet in 0..4 {
        let start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() && pos - start < 4 {
            pos += 1;
        }
        let len = pos - start;
        if !(1..=3).contains(&len) {
            return None;
        }
        let value = std::str::from_utf8(&bytes[start..pos])
            .ok()?
            .parse::<u16>()
            .ok()?;
        if value > 255 {
            return None;
        }
        if octet < 3 {
            if bytes.get(pos) != Some(&b'.') {
                return None;
            }
            pos += 1;
        }
    }
    if bytes
        .get(pos)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'.')
    {
        return None;
    }
    Some(pos)
}

fn match_ipv6(bytes: &[u8]) -> Option<usize> {
    let bracketed = bytes.first() == Some(&b'[');
    let inner_start = usize::from(bracketed);
    let mut pos = inner_start;
    let mut colons = 0usize;
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b':' {
            colons += 1;
            pos += 1;
        } else if b.is_ascii_hexdigit() || b == b'.' {
            pos += 1;
        } else {
            break;
        }
    }
    if colons < 2 || pos == inner_start {
        return None;
    }
    let addr_str = std::str::from_utf8(&bytes[inner_start..pos]).ok()?;
    addr_str.parse::<std::net::Ipv6Addr>().ok()?;
    if bytes.get(pos) == Some(&b'%') {
        let zone_start = pos + 1;
        let zone_len = bytes[zone_start..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            .count();
        if zone_len > 0 {
            pos = zone_start + zone_len;
        }
    }
    if bracketed {
        if bytes.get(pos) != Some(&b']') {
            return None;
        }
        pos += 1;
    } else if bytes.get(pos).is_some_and(u8::is_ascii_alphanumeric) {
        return None;
    }
    Some(pos)
}

fn match_mdns_host(bytes: &[u8]) -> Option<usize> {
    let len = bytes
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        .count();
    if len <= 6 {
        return None;
    }
    let token = std::str::from_utf8(&bytes[..len]).ok()?;
    let trimmed = token.trim_end_matches('.');
    if trimmed.len() <= 6 || !trimmed[trimmed.len() - 6..].eq_ignore_ascii_case(".local") {
        return None;
    }
    let prefix = &trimmed[..trimmed.len() - 6];
    if prefix.is_empty()
        || prefix.starts_with('.')
        || prefix.ends_with('.')
        || !prefix.bytes().any(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(trimmed.len())
}

#[cfg(test)]
fn redact(text: &str, user: &str, host: &str) -> String {
    redact_with_home(text, user, host, "")
}

fn redact_with_home(text: &str, user: &str, host: &str, home: &str) -> String {
    // Redact before truncating: a boundary must not expose half of an address.
    let mut text = crate::storage::label(&serde_json::json!(text), 4096);
    if !home.is_empty() && home.chars().count() >= 3 {
        text = replace_case_insensitive(&text, home, "[redacted-path]");
    }
    text = redact_home_paths(&text);
    let short_host = host.split('.').next().unwrap_or("");
    for (needle, replacement) in [
        (host, "[redacted-host]"),
        (short_host, "[redacted-host]"),
        (user, "[redacted-user]"),
    ] {
        if !needle.is_empty() && (needle.chars().count() >= 3 || text.eq_ignore_ascii_case(needle))
        {
            text = replace_case_insensitive(&text, needle, replacement);
        }
    }
    let mut result = String::new();
    let mut offset = 0;
    while offset < text.len() {
        let bytes = &text.as_bytes()[offset..];
        let prev_byte = offset.checked_sub(1).map(|i| text.as_bytes()[i]);
        let at_alnum_boundary = prev_byte.is_none_or(|b| !b.is_ascii_alphanumeric());
        let at_host_boundary =
            prev_byte.is_none_or(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'.' | b'-'));
        let at_ip_boundary = prev_byte.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'.');

        if at_alnum_boundary {
            if let Some(len) = match_uuid(bytes)
                .or_else(|| match_separated_hex(bytes))
                .or_else(|| match_compact_hex(bytes))
            {
                result.push_str("[redacted-address]");
                offset += len;
                continue;
            }
        }
        if at_ip_boundary {
            if let Some(len) = match_ipv4(bytes).or_else(|| match_ipv6(bytes)) {
                result.push_str("[redacted-address]");
                offset += len;
                continue;
            }
        }
        if at_host_boundary {
            if let Some(len) = match_mdns_host(bytes) {
                result.push_str("[redacted-host]");
                offset += len;
                continue;
            }
        }
        let ch = text[offset..].chars().next().unwrap();
        result.push(ch);
        offset += ch.len_utf8();
    }
    result.chars().take(240).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn report_redacts_identifiers_and_ignores_unselected_fields() {
        let snapshot = json!({"devices":[
            {"name":"raw-node", "label":"raw-node", "direction":"output"},
            {"name":"bt", "label":"Alice's AirPods on LAPTOP (00:11:22:33:44:55:66:77)", "direction":"output"}
        ],
            "routes":[{"direction":"playback", "labels":[
                "alice@workstation AA:BB:cc:DD:ee:ff aabbccddeeff 0123456789abcdef 550e8400-e29b-41d4-a716-446655440000",
                "raop://192.168.1.42 [fe80::1%wlan0] studio-mac.local /home/li/audio Browser\u{202e}\nplaying"
            ]}],
            "logs":"private logs", "media.title":"private title"});
        let report = support_report(&snapshot, "alice", "laptop.corp.example");
        for forbidden in [
            "raw-node",
            "alice",
            "Alice",
            "laptop",
            "LAPTOP",
            "AA:BB",
            "aabbcc",
            "66:77",
            "cdef",
            "446655440000",
            "192.168.1.42",
            "fe80::1",
            "wlan0",
            "studio-mac.local",
            "/home/li",
            "private logs",
            "private title",
            "\u{202e}",
        ] {
            assert!(
                !report.contains(forbidden),
                "{forbidden} leaked in:\n{report}"
            );
        }
        assert!(report.contains("[redacted-address]"));
        assert!(report.contains("[redacted-host]"));
        assert!(report.contains("[redacted-path]"));
        assert!(report.contains("Unnamed output device"));
        assert_eq!(redact("a DAC", "a", ""), "a DAC");
    }
}
