// Copyright 2026, The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! ISO 7816-4 Command-APDU framing parser.

/// ISO 7816-4 status word `6700` (Wrong length).
pub const SW_WRONG_LENGTH: [u8; 2] = [0x67, 0x00];

const APDU_HEADER_LEN: usize = 4;
const APDU_EXTENDED_LENGTH_MARKER: u8 = 0x00;
const APDU_EXTENDED_LC_LEN: usize = 2;
const APDU_SHORT_LE_WILDCARD: usize = 256;
const APDU_EXTENDED_LE_WILDCARD: usize = 65536;

/// Borrowed view of a validated ISO 7816-4 Command-APDU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParsedApdu<'a> {
    pub cla: u8,
    pub ins: u8,
    pub p1: u8,
    pub p2: u8,
    pub data: &'a [u8],
    pub le: Option<usize>,
}

/// Parses raw ISO 7816-4 Command-APDU bytes (Cases 1, 2S, 2E, 3S, 3E, 4S, and 4E).
pub fn parse_apdu(apdu: &[u8]) -> Result<ParsedApdu<'_>, [u8; 2]> {
    let Some((header, rest)) = apdu.split_first_chunk::<APDU_HEADER_LEN>() else {
        return Err(SW_WRONG_LENGTH);
    };
    let &[cla, ins, p1, p2] = header;

    let Some((&first_byte, tail)) = rest.split_first() else {
        return Ok(ParsedApdu { cla, ins, p1, p2, data: &[], le: None });
    };

    if tail.is_empty() {
        let le = if first_byte == 0 { APDU_SHORT_LE_WILDCARD } else { usize::from(first_byte) };
        return Ok(ParsedApdu { cla, ins, p1, p2, data: &[], le: Some(le) });
    }

    if first_byte == APDU_EXTENDED_LENGTH_MARKER {
        if let &[hi, lo] = tail {
            let raw = usize::from(u16::from_be_bytes([hi, lo]));
            let le = if raw == 0 { APDU_EXTENDED_LE_WILDCARD } else { raw };
            return Ok(ParsedApdu { cla, ins, p1, p2, data: &[], le: Some(le) });
        }
        let Some((lc_bytes, data_and_le)) = tail.split_first_chunk::<APDU_EXTENDED_LC_LEN>() else {
            return Err(SW_WRONG_LENGTH);
        };
        let lc = usize::from(u16::from_be_bytes(*lc_bytes));
        if lc == 0 {
            return Err(SW_WRONG_LENGTH);
        }
        let Some((data, le_slice)) = data_and_le.split_at_checked(lc) else {
            return Err(SW_WRONG_LENGTH);
        };
        if le_slice.is_empty() {
            return Ok(ParsedApdu { cla, ins, p1, p2, data, le: None });
        }
        if let &[hi, lo] = le_slice {
            let raw = usize::from(u16::from_be_bytes([hi, lo]));
            let le = if raw == 0 { APDU_EXTENDED_LE_WILDCARD } else { raw };
            return Ok(ParsedApdu { cla, ins, p1, p2, data, le: Some(le) });
        }
        Err(SW_WRONG_LENGTH)
    } else {
        let lc = usize::from(first_byte);
        let Some((data, le_slice)) = tail.split_at_checked(lc) else {
            return Err(SW_WRONG_LENGTH);
        };
        if le_slice.is_empty() {
            return Ok(ParsedApdu { cla, ins, p1, p2, data, le: None });
        }
        if let &[le_byte] = le_slice {
            let le = if le_byte == 0 { APDU_SHORT_LE_WILDCARD } else { usize::from(le_byte) };
            return Ok(ParsedApdu { cla, ins, p1, p2, data, le: Some(le) });
        }
        Err(SW_WRONG_LENGTH)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_apdu_case1_has_no_data_and_no_le() {
        let raw = [0x90, 0xA4, 0x04, 0x0C];
        let apdu = parse_apdu(&raw).unwrap();
        assert_eq!(apdu.cla, 0x90);
        assert_eq!(apdu.ins, 0xA4);
        assert_eq!(apdu.p1, 0x04);
        assert_eq!(apdu.p2, 0x0C);
        assert_eq!(apdu.data, []);
        assert_eq!(apdu.le, None);
    }

    #[test]
    fn parse_apdu_case2s_parses_explicit_short_le() {
        let apdu = parse_apdu(&[0x00, 0xB0, 0x00, 0x00, 0x0F]).unwrap();
        assert_eq!(apdu.le, Some(15));
        assert_eq!(apdu.data, []);
    }

    #[test]
    fn parse_apdu_case2s_maps_zero_short_le_to_256() {
        let apdu = parse_apdu(&[0x00, 0xB0, 0x00, 0x00, 0x00]).unwrap();
        assert_eq!(apdu.le, Some(256));
        assert_eq!(apdu.data, []);
    }

    #[test]
    fn parse_apdu_case2e_parses_explicit_extended_le() {
        let apdu = parse_apdu(&[0x00, 0xB0, 0x00, 0x00, 0x00, 0x01, 0x02]).unwrap();
        assert_eq!(apdu.le, Some(258));
        assert_eq!(apdu.data, []);
    }

    #[test]
    fn parse_apdu_case2e_maps_zero_extended_le_to_65536() {
        let apdu = parse_apdu(&[0x00, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x00]).unwrap();
        assert_eq!(apdu.le, Some(65536));
        assert_eq!(apdu.data, []);
    }

    #[test]
    fn parse_apdu_case3s_parses_short_payload_without_le() {
        let short_apdu = parse_apdu(&[0x00, 0xA4, 0x00, 0x00, 0x02, 0xE1, 0x04]).unwrap();
        assert_eq!(short_apdu.data, &[0xE1, 0x04]);
        assert_eq!(short_apdu.le, None);
    }

    #[test]
    fn parse_apdu_case3e_parses_extended_payload_without_le() {
        let extended_raw = [0x00, 0xD6, 0x00, 0x00, 0x00, 0x00, 0x05, 0x11, 0x22, 0x33, 0x44, 0x55];
        let extended_apdu = parse_apdu(&extended_raw).unwrap();
        assert_eq!(extended_apdu.data, &[0x11, 0x22, 0x33, 0x44, 0x55]);
        assert_eq!(extended_apdu.le, None);
    }

    #[test]
    fn parse_apdu_case4s_parses_short_data_and_le() {
        let short_apdu = parse_apdu(&[0x00, 0xA4, 0x04, 0x00, 0x02, 0x11, 0x22, 0x00]).unwrap();
        assert_eq!(short_apdu.data, &[0x11, 0x22]);
        assert_eq!(short_apdu.le, Some(256));
    }

    #[test]
    fn parse_apdu_case4s_parses_non_zero_short_le() {
        let short_apdu = parse_apdu(&[0x90, 0xA4, 0x04, 0x0C, 0x02, 0x11, 0x22, 0x0F]).unwrap();
        assert_eq!(short_apdu.data, &[0x11, 0x22]);
        assert_eq!(short_apdu.le, Some(15));
    }

    #[test]
    fn parse_apdu_case4e_parses_extended_data_and_le() {
        let extended_raw = [0x00, 0xA4, 0x04, 0x00, 0x00, 0x00, 0x02, 0xAA, 0xBB, 0x01, 0x02];
        let extended_apdu = parse_apdu(&extended_raw).unwrap();
        assert_eq!(extended_apdu.data, &[0xAA, 0xBB]);
        assert_eq!(extended_apdu.le, Some(258));
    }

    #[test]
    fn parse_apdu_case4e_maps_zero_extended_le_to_65536() {
        let extended_raw = [0x00, 0xA4, 0x04, 0x0C, 0x00, 0x00, 0x02, 0xAA, 0xBB, 0x00, 0x00];
        let extended_apdu = parse_apdu(&extended_raw).unwrap();
        assert_eq!(extended_apdu.data, &[0xAA, 0xBB]);
        assert_eq!(extended_apdu.le, Some(65536));
    }

    #[test]
    fn parse_apdu_rejects_one_byte_after_extended_marker() {
        assert_eq!(parse_apdu(&[0x00, 0xA4, 0x00, 0x00, 0x00, 0x01]), Err(SW_WRONG_LENGTH));
    }

    #[test]
    fn parse_apdu_rejects_truncated_header() {
        assert_eq!(parse_apdu(&[0x00, 0xA4, 0x00]), Err(SW_WRONG_LENGTH));
    }

    #[test]
    fn parse_apdu_rejects_short_lc_overflow() {
        assert_eq!(parse_apdu(&[0x00, 0xA4, 0x00, 0x00, 0x05, 0x01]), Err(SW_WRONG_LENGTH));
    }

    #[test]
    fn parse_apdu_rejects_zero_extended_lc() {
        assert_eq!(
            parse_apdu(&[0x00, 0xA4, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01]),
            Err(SW_WRONG_LENGTH)
        );
    }

    #[test]
    fn parse_apdu_rejects_trailing_bytes_after_short_le() {
        let short_trailing =
            [0x00, 0xA4, 0x04, 0x00, 0x07, 0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x01, 0x00, 0xFF];
        assert_eq!(parse_apdu(&short_trailing), Err(SW_WRONG_LENGTH));
    }

    #[test]
    fn parse_apdu_rejects_trailing_bytes_after_extended_le() {
        let extended_trailing =
            [0x00, 0xA4, 0x04, 0x00, 0x00, 0x00, 0x02, 0xAA, 0xBB, 0x01, 0x00, 0xFF];
        assert_eq!(parse_apdu(&extended_trailing), Err(SW_WRONG_LENGTH));
    }

    #[test]
    fn parse_apdu_rejects_extended_lc_larger_than_remaining_data() {
        let raw = [0x00, 0xD6, 0x00, 0x00, 0x00, 0x00, 0x05, 0xAA, 0xBB];
        assert_eq!(parse_apdu(&raw), Err(SW_WRONG_LENGTH));
    }
}
