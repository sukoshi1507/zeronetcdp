use netcore::model::Protocol;
use netcore::netwatch;
use netcore::parse::{ParseError, parse_frame};

fn lldp_tlv(kind: u16, value: &[u8]) -> Vec<u8> {
    let mut out = ((kind << 9) | value.len() as u16).to_be_bytes().to_vec();
    out.extend_from_slice(value);
    out
}

fn lldp_frame(extra: &[Vec<u8>]) -> Vec<u8> {
    let mut f = vec![0x01, 0x80, 0xC2, 0, 0, 0x0E, 2, 0, 0, 0, 0, 9, 0x88, 0xCC];
    f.extend(lldp_tlv(1, &[4, 2, 0, 0, 0, 0, 1]));
    f.extend(lldp_tlv(2, &[5, b'G', b'i', b'1']));
    f.extend(lldp_tlv(3, &[0, 120]));
    for tlv in extra {
        f.extend_from_slice(tlv);
    }
    f.extend(lldp_tlv(0, &[]));
    f
}

#[test]
fn lldp_voice_vlan_and_poe() {
    // LLDP-MED voice policy: tagged, VLAN 150. 802.3 PoE: PSE, enabled,
    // class 4, 30 W requested and allocated.
    let policy = (1u32 << 22) | (150 << 9);
    let mut med = vec![0x00, 0x12, 0xBB, 2, 1];
    med.extend_from_slice(&policy.to_be_bytes()[1..]);
    let power = [
        0x00,
        0x12,
        0x0F,
        2,
        0b0000_0111,
        1,
        4,
        0x42,
        0x01,
        0x2C,
        0x01,
        0x2C,
    ];
    let n = parse_frame(&lldp_frame(&[lldp_tlv(127, &med), lldp_tlv(127, &power)])).unwrap();
    assert_eq!(n.voice_vlan, Some(150));
    let poe = n.poe.unwrap();
    assert_eq!(poe.device_type.as_deref(), Some("PSE"));
    assert_eq!(poe.enabled, Some(true));
    assert_eq!(poe.class, Some(4));
    assert_eq!(poe.available_mw, Some(30_000));
    assert_eq!(poe.requested_mw, Some(30_000));
}

#[test]
fn lldp_med_unknown_policy_has_no_voice_vlan() {
    let policy = (1u32 << 23) | (1u32 << 22) | (150 << 9);
    let mut med = vec![0x00, 0x12, 0xBB, 2, 1];
    med.extend_from_slice(&policy.to_be_bytes()[1..]);
    let n = parse_frame(&lldp_frame(&[lldp_tlv(127, &med)])).unwrap();
    assert_eq!(n.voice_vlan, None);
    assert!(n.poe.is_none());
}

fn cdp_tlv(kind: u16, value: &[u8]) -> Vec<u8> {
    let mut out = kind.to_be_bytes().to_vec();
    out.extend_from_slice(&(value.len() as u16 + 4).to_be_bytes());
    out.extend_from_slice(value);
    out
}

fn cdp_frame() -> Vec<u8> {
    let mut cdp = vec![2, 180, 0, 0];
    cdp.extend(cdp_tlv(0x0001, b"sw-lab-1"));
    cdp.extend(cdp_tlv(0x0003, b"GigabitEthernet1/0/24"));
    cdp.extend(cdp_tlv(0x000a, &20u16.to_be_bytes()));
    let mut out = vec![0x01, 0x00, 0x0c, 0xcc, 0xcc, 0xcc, 2, 0, 0, 0, 0, 2];
    out.extend_from_slice(&(cdp.len() as u16 + 8).to_be_bytes());
    out.extend_from_slice(&[0xaa, 0xaa, 0x03, 0x00, 0x00, 0x0c, 0x20, 0x00]);
    out.extend(cdp);
    out
}

#[test]
fn cdp_fields() {
    let n = parse_frame(&cdp_frame()).unwrap();
    assert_eq!(n.protocol, Protocol::Cdp);
    assert_eq!(n.display_name(), "sw-lab-1");
    assert_eq!(n.port_id, "GigabitEthernet1/0/24");
    assert_eq!(n.native_vlan, Some(20));
    assert_eq!(n.ttl, 180);
}

/// Truncated and corrupted input must never panic.
#[test]
fn hostile_input_is_survived() {
    let sample = cdp_frame();
    for len in 0..sample.len() {
        let _ = parse_frame(&sample[..len]);
        let _ = netwatch::parse(&sample[..len]);
    }
    for i in 0..sample.len() {
        for value in [0, 1, 3, 4, 0x7F, 0x80, 0xFE, 0xFF] {
            let mut bad = sample.clone();
            bad[i] = value;
            let _ = parse_frame(&bad);
            let _ = netwatch::parse(&bad);
        }
    }
    assert_eq!(parse_frame(&[0; 60]), Err(ParseError::NotDiscovery));
}
