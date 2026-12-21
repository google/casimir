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

use super::*;

#[test]
fn empty_data_presence_check_is_echoed_by_active_reader() {
    let mut world = T4atWorld::given_activated_tag(51, &DEFAULT_UID_7B, "Echo");
    world.when_data_received(1, 51, &[]);
    world.then_data_matches(&[]);
}

#[test]
fn select_t4t_v2_aid_returns_9000() {
    let mut world = T4atWorld::given_activated_tag(20, &DEFAULT_UID_7B, "Payload");
    world.when_data_received(1, 20, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);
}

#[test]
fn select_t4t_v1_aid_returns_9000() {
    let mut world = T4atWorld::given_activated_tag(20, &DEFAULT_UID_7B, "Payload");
    world.when_data_received(1, 20, &CMD_SELECT_AID_V1);
    world.then_data_matches(&SW_OK);
}

#[test]
fn broadcast_data_packet_is_ignored() {
    let mut world = T4atWorld::given_activated_tag(22, &DEFAULT_UID_7B, "BroadcastData");
    world.when_data_received(1, u16::MAX, &CMD_SELECT_AID_V2);
    world.then_action_is_none();
}

#[test]
fn select_unknown_aid_returns_6a82() {
    let mut world = T4atWorld::given_activated_tag(21, &DEFAULT_UID_7B, "Payload");
    let unknown = [0x00, 0xA4, 0x04, 0x00, 0x07, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];
    world.when_data_received(1, 21, &unknown);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn select_ef_with_p2_no_fci_0x0c_succeeds() {
    let mut world = T4atWorld::given_activated_tag(23, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(1, 23, &CMD_SELECT_CC_NO_FCI);
    world.then_data_matches(&SW_OK);
}

#[test]
fn read_cc_file_returns_15_byte_t4t_v2_capability_container() {
    let mut world = T4atWorld::given_activated_tag(30, &DEFAULT_UID_7B, "Hello World");
    world.when_data_received(1, 30, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 30, &CMD_READ_CC_ALL);
    world.then_data_matches(&[
        0x00, 0x0F, 0x20, 0x00, 0xFF, 0x00, 0xFF, 0x04, 0x06, 0xE1, 0x04, 0x10, 0x00, 0x00, 0x00,
        0x90, 0x00,
    ]);
}

#[test]
fn read_ndef_nlen_returns_2_byte_big_endian_payload_length() {
    let mut world = T4atWorld::given_activated_tag(30, &DEFAULT_UID_7B, "Hello World");
    world.when_data_received(1, 30, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 30, &CMD_READ_NLEN);
    world.then_data_matches(&[0x00, 0x12, 0x90, 0x00]);
}

#[test]
fn read_binary_case1_without_le_defaults_to_256_bytes() {
    let mut world = T4atWorld::given_activated_tag(30, &DEFAULT_UID_7B, "Hello World");
    world.when_data_received(1, 30, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 30, &[0x00, 0xB0, 0x00, 0x00]);
    world.then_data_length_is(258);
    world.then_data_ends_with(&SW_OK);
}

#[test]
fn read_binary_with_le_zero_returns_256_bytes() {
    let mut world = T4atWorld::given_activated_tag(30, &DEFAULT_UID_7B, "Hello World");
    world.when_data_received(1, 30, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 30, &[0x00, 0xB0, 0x00, 0x00, 0x00]);
    world.then_data_length_is(258);
    world.then_data_ends_with(&SW_OK);
}

#[test]
fn read_binary_with_offset_and_explicit_le_returns_requested_slice() {
    let mut world = T4atWorld::given_activated_tag(30, &DEFAULT_UID_7B, "Hello World");
    world.when_data_received(1, 30, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 30, &[0x00, 0xB0, 0x00, 0x02, 0x05]);
    world.then_data_matches(&[0xD1, 0x01, 0x0E, 0x54, 0x02, 0x90, 0x00]);
}

#[test]
fn read_binary_without_selected_ef_returns_6a82() {
    let mut world = T4atWorld::given_activated_tag(31, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(1, 31, &CMD_READ_NLEN);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn unformatted_tag_rejects_select_aid_with_6a82() {
    let mut world = T4atWorld::given_activated_unformatted_tag(35, &DEFAULT_UID_7B);
    world.when_data_received(1, 35, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn unformatted_tag_rejects_select_ef_with_6a82() {
    let mut world = T4atWorld::given_activated_unformatted_tag(35, &DEFAULT_UID_7B);
    world.when_data_received(1, 35, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn unformatted_tag_rejects_read_binary_with_6a82() {
    let mut world = T4atWorld::given_activated_unformatted_tag(35, &DEFAULT_UID_7B);
    world.when_data_received(1, 35, &CMD_READ_NLEN);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn invalid_p1_on_select_returns_6a86() {
    let mut world = T4atWorld::given_activated_tag(91, &DEFAULT_UID_7B, "Err");
    world.when_data_received(1, 91, &[0x00, 0xA4, 0x02, 0x00, 0x02, 0xE1, 0x04]);
    world.then_data_matches(&SW_INCORRECT_P1P2);
}

#[test]
fn invalid_p2_on_select_aid_returns_6a86() {
    let mut world = T4atWorld::given_activated_tag(92, &DEFAULT_UID_7B, "Err");
    let bad_p2_aid = [0x00, 0xA4, 0x04, 0x01, 0x07, 0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x01, 0x00];
    world.when_data_received(1, 92, &bad_p2_aid);
    world.then_data_matches(&SW_INCORRECT_P1P2);
}

#[test]
fn invalid_p2_on_select_ef_returns_6a86() {
    let mut world = T4atWorld::given_activated_tag(92, &DEFAULT_UID_7B, "Err");
    world.when_data_received(1, 92, &[0x00, 0xA4, 0x00, 0x01, 0x02, 0xE1, 0x04]);
    world.then_data_matches(&SW_INCORRECT_P1P2);
}

#[test]
fn select_file_with_invalid_length_returns_6700() {
    let mut world = T4atWorld::given_activated_unformatted_tag(93, &DEFAULT_UID_7B);
    world.when_data_received(1, 93, &[0x00, 0xA4, 0x00, 0x00, 0x01, 0xE1]);
    world.then_data_matches(&SW_WRONG_LENGTH);
}

#[test]
fn select_unknown_file_returns_6a82() {
    let mut world = T4atWorld::given_activated_tag(94, &DEFAULT_UID_7B, "Err");
    world.when_data_received(1, 94, &[0x00, 0xA4, 0x00, 0x00, 0x02, 0xE1, 0x05]);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn read_binary_with_non_empty_payload_returns_6700() {
    let mut world = T4atWorld::given_activated_tag(95, &DEFAULT_UID_7B, "Err");
    world.when_data_received(1, 95, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 95, &[0x00, 0xB0, 0x00, 0x00, 0x02, 0xAA, 0xBB]);
    world.then_data_matches(&SW_WRONG_LENGTH);
}

#[test]
fn read_binary_with_out_of_bounds_offset_returns_6b00() {
    let mut world = T4atWorld::given_activated_tag(96, &DEFAULT_UID_7B, "Err");
    world.when_data_received(1, 96, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 96, &[0x00, 0xB0, 0x13, 0x88, 0x05]);
    world.then_data_matches(&SW_WRONG_P1P2);
}

#[test]
fn unsupported_ins_returns_6d00() {
    let mut world = T4atWorld::given_activated_tag(97, &DEFAULT_UID_7B, "Err");
    world.when_data_received(1, 97, &[0x00, 0xEE, 0x00, 0x00]);
    world.then_data_matches(&SW_INS_NOT_SUPPORTED);
}

#[test]
fn unsupported_cla_returns_6e00() {
    let mut world = T4atWorld::given_activated_tag(98, &DEFAULT_UID_7B, "Err");
    world.when_data_received(1, 98, &[0x55, 0x11, 0x00, 0x00]);
    world.then_data_matches(&SW_CLA_NOT_SUPPORTED);
}

#[test]
fn proprietary_cla_0x80_select_returns_6e00() {
    let mut world = T4atWorld::given_activated_tag(99, &DEFAULT_UID_7B, "Err");
    let apdu = [0x80, 0xA4, 0x04, 0x00, 0x07, 0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x01];
    world.when_data_received(1, 99, &apdu);
    world.then_data_matches(&SW_CLA_NOT_SUPPORTED);
}

#[test]
fn malformed_iso_apdu_returns_6700() {
    let mut world = T4atWorld::given_activated_tag(66, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(1, 66, &[CLA_STANDARD, INS_SELECT, 0x04, 0x00, 0x05, 0x01]);
    world.then_data_matches(&SW_WRONG_LENGTH);
}
