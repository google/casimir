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
fn update_binary_writes_ndef_payload_to_selected_e104_file() {
    let mut world = T4atWorld::given_activated_tag(40, &DEFAULT_UID_7B, "Initial");
    world.when_data_received(1, 40, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);

    world.when_update_binary(1, 40, 0, &[0x00, 0x05, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE]);
    world.then_data_matches(&SW_OK);
    assert_eq!(world.tag.live_ndef_bytes(), &[0xAA, 0xBB, 0xCC, 0xDD, 0xEE]);
}

#[test]
fn update_binary_with_oversized_nlen_clamps_live_ndef_bytes_to_capacity() {
    let mut world = T4atWorld::given_activated_tag(41, &DEFAULT_UID_7B, "Initial");
    world.when_data_received(1, 41, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);

    world.when_update_binary(1, 41, 0, &[0xFF, 0xFF]);
    world.then_data_matches(&SW_OK);
    assert_eq!(world.tag.live_ndef_bytes().len(), MAX_T4AT_NDEF_MESSAGE_BYTES);
}

#[test]
fn read_only_tag_rejects_update_binary_with_6985() {
    let mut world = T4atWorld::given_read_only_tag(60, &DEFAULT_UID_7B, "Locked");
    world.when_activated(1, 60);
    world.when_data_received(1, 60, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);

    world.when_update_binary(1, 60, 0, &[0x00, 0x02, 0x11, 0x22]);
    world.then_data_matches(&SW_CONDITIONS_NOT_SATISFIED);
}

#[test]
fn cc_file_rejects_update_binary_before_write_access_byte_with_6985() {
    let mut world = T4atWorld::given_activated_tag(63, &DEFAULT_UID_7B, "Header Guard");
    world.when_data_received(1, 63, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);

    world.when_update_binary(1, 63, 0, &[0x00, 0x10]);
    world.then_data_matches(&SW_CONDITIONS_NOT_SATISFIED);
}

#[test]
fn full_cc_rewrite_with_unchanged_header_locks_tag_read_only() {
    let mut world = T4atWorld::given_activated_tag(65, &DEFAULT_UID_7B, "Full Rewrite");
    world.when_data_received(1, 65, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);

    let mut full_cc = T4atTag::build_cc_file(false);
    full_cc[CC_WRITE_ACCESS_OFFSET] = CC_ACCESS_DISABLED;
    world.when_update_binary(1, 65, 0, &full_cc);
    world.then_data_matches(&SW_OK);
    assert!(world.tag.is_read_only());
}

#[test]
fn dynamic_cc_lock_latches_read_only_and_rejects_subsequent_writes_with_6985() {
    let mut world = T4atWorld::given_activated_tag(64, &DEFAULT_UID_7B, "Dynamic Lock");
    let write_access_offset = u16::try_from(CC_WRITE_ACCESS_OFFSET).unwrap();
    world.when_data_received(1, 64, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);

    world.when_update_binary(1, 64, write_access_offset, &[CC_ACCESS_DISABLED]);
    world.then_data_matches(&SW_OK);
    assert!(world.tag.is_read_only());

    world.when_data_received(1, 64, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_update_binary(1, 64, 0, &[0x00, 0x02, 0x11, 0x22]);
    world.then_data_matches(&SW_CONDITIONS_NOT_SATISFIED);
}

#[test]
fn extended_length_update_and_read_binary_round_trip() {
    let mut world = T4atWorld::given_activated_tag(70, &DEFAULT_UID_7B, "");
    world.when_data_received(1, 70, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);

    let payload_len: usize = 300;
    let total_write_len = payload_len + NLEN_HEADER_BYTES;
    let lc_bytes = u16::try_from(total_write_len).unwrap().to_be_bytes();
    let nlen_bytes = u16::try_from(payload_len).unwrap().to_be_bytes();
    let payload = [0x42u8; 300];
    let ext_update = [
        &[CLA_STANDARD, INS_UPDATE_BINARY, 0x00, 0x00, 0x00][..],
        &lc_bytes,
        &nlen_bytes,
        &payload,
    ]
    .concat();

    world.when_data_received(1, 70, &ext_update);
    world.then_data_matches(&SW_OK);
    assert_eq!(world.tag.live_ndef_bytes().len(), payload_len);

    let ext_read = [&[CLA_STANDARD, INS_READ_BINARY, 0x00, 0x00, 0x00][..], &lc_bytes].concat();
    world.when_data_received(1, 70, &ext_read);

    let expected_ext = [&nlen_bytes[..], &payload, &SW_OK].concat();
    world.then_data_matches(&expected_ext);
}

#[test]
fn unformatted_tag_rejects_update_binary_with_6a82() {
    let mut world = T4atWorld::given_activated_unformatted_tag(74, &DEFAULT_UID_7B);
    world.when_update_binary(1, 74, 0, &[0x00, 0x02, 0xAA, 0xBB]);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn update_binary_on_cc_rejects_invalid_access_byte() {
    let mut world = T4atWorld::given_activated_tag(114, &DEFAULT_UID_7B, "Test");
    let write_access_offset = u16::try_from(CC_WRITE_ACCESS_OFFSET).unwrap();

    world.when_data_received(1, 114, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);

    world.when_update_binary(1, 114, write_access_offset, &[0x42]);
    world.then_data_matches(&SW_CONDITIONS_NOT_SATISFIED);
    assert!(!world.tag.is_read_only());
}

#[test]
fn update_binary_on_cc_rejects_length_overflow() {
    let mut world = T4atWorld::given_activated_tag(115, &DEFAULT_UID_7B, "Test");
    world.when_data_received(1, 115, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);

    world.when_update_binary(1, 115, 0, &[0u8; CC_FILE_LEN + 1]);
    world.then_data_matches(&SW_WRONG_LENGTH);
}

#[test]
fn update_binary_at_cc_end_offset_returns_6b00() {
    let mut world = T4atWorld::given_activated_tag(201, &DEFAULT_UID_7B, "Bounds");
    world.when_data_received(1, 201, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);

    let end_offset = u16::try_from(CC_FILE_LEN).unwrap();
    world.when_update_binary(1, 201, end_offset, &[CC_ACCESS_GRANTED]);
    world.then_data_matches(&SW_WRONG_P1P2);
}

#[test]
fn update_binary_with_empty_data_returns_6700() {
    let mut world = T4atWorld::given_activated_tag(206, &DEFAULT_UID_7B, "EmptyUpdate");
    world.when_data_received(1, 206, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);

    world.when_data_received(1, 206, &[CLA_STANDARD, INS_UPDATE_BINARY, 0x00, 0x00]);
    world.then_data_matches(&SW_WRONG_LENGTH);
}

#[test]
fn update_binary_without_selected_file_returns_6a82() {
    let mut world = T4atWorld::given_activated_tag(207, &DEFAULT_UID_7B, "NoFile");
    world.when_update_binary(1, 207, 0, &[0x00, 0x00]);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn update_binary_with_app_selected_returns_6a82() {
    let mut world = T4atWorld::given_activated_tag(208, &DEFAULT_UID_7B, "AppOnly");
    world.when_data_received(1, 208, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);

    world.when_update_binary(1, 208, 0, &[0x00, 0x00]);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn apply_update_unformat_preserves_active_reader() {
    let mut world = T4atWorld::given_activated_tag(30, &DEFAULT_UID_7B, "Initial");
    world.tag.apply_update(&T4atUpdate { formatted: Some(false), ..Default::default() }).unwrap();

    assert!(!world.tag.is_formatted());
    assert_eq!(world.tag.live_ndef_bytes(), []);
    assert_eq!(world.tag.active_reader(), Some(1));
}

#[test]
fn apply_update_hide_clears_active_reader() {
    let mut world = T4atWorld::given_activated_tag(31, &DEFAULT_UID_7B, "Initial");
    world.tag.apply_update(&T4atUpdate { visible: Some(false), ..Default::default() }).unwrap();

    assert!(!world.tag.is_visible());
    assert_eq!(world.tag.active_reader(), None);
}

#[test]
fn apply_update_formats_blank_tag_and_sets_ndef_and_read_only() {
    let mut world = T4atWorld::given_unformatted_tag(32, &DEFAULT_UID_7B);
    let new_ndef = ndef_text("Updated");
    world
        .tag
        .apply_update(&T4atUpdate {
            visible: Some(true),
            formatted: Some(true),
            ndef_message: Some(&new_ndef),
            read_only: Some(true),
            ..Default::default()
        })
        .unwrap();

    assert!(world.tag.is_visible());
    assert!(world.tag.is_formatted());
    assert!(world.tag.is_read_only());
    assert_eq!(world.tag.live_ndef_bytes(), new_ndef.as_slice());
}

#[test]
fn apply_update_with_oversized_ndef_returns_error_without_partial_mutation() {
    let world_init = T4atWorld::given_formatted_tag(105, &DEFAULT_UID_7B, "Initial");
    let mut tag = world_init.tag;
    let oversized = [0u8; MAX_T4AT_NDEF_MESSAGE_BYTES + 1];
    let err = tag
        .apply_update(&T4atUpdate {
            visible: Some(false),
            ndef_message: Some(&oversized),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(
        err,
        T4atError::NdefTooLarge {
            len_bytes: MAX_T4AT_NDEF_MESSAGE_BYTES + 1,
            max_bytes: MAX_T4AT_NDEF_MESSAGE_BYTES,
        }
    );
    assert!(tag.is_visible());
}

#[test]
fn apply_update_read_only_true_on_formatted_tag_updates_cc_and_rejects_update_binary() {
    let mut world = T4atWorld::given_activated_tag(209, &DEFAULT_UID_7B, "Writable");
    world.tag.apply_update(&T4atUpdate { read_only: Some(true), ..Default::default() }).unwrap();

    world.when_data_received(1, 209, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 209, &CMD_READ_CC_ALL);
    world.then_data_ends_with(&SW_OK);
    assert_eq!(world.last_data().get(CC_WRITE_ACCESS_OFFSET), Some(&CC_ACCESS_DISABLED));

    world.when_data_received(1, 209, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_update_binary(1, 209, 0, &[0x00, 0x02, 0x11, 0x22]);
    world.then_data_matches(&SW_CONDITIONS_NOT_SATISFIED);
}

#[test]
fn apply_update_read_only_false_on_formatted_tag_updates_cc_and_allows_update_binary() {
    let mut world = T4atWorld::given_read_only_tag(210, &DEFAULT_UID_7B, "Locked");
    world.when_activated(1, 210);
    world.tag.apply_update(&T4atUpdate { read_only: Some(false), ..Default::default() }).unwrap();

    world.when_data_received(1, 210, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 210, &CMD_READ_CC_ALL);
    world.then_data_ends_with(&SW_OK);
    assert_eq!(world.last_data().get(CC_WRITE_ACCESS_OFFSET), Some(&CC_ACCESS_GRANTED));

    world.when_data_received(1, 210, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_update_binary(1, 210, 0, &[0x00, 0x02, 0xAA, 0xBB]);
    world.then_data_matches(&SW_OK);
    assert_eq!(world.tag.live_ndef_bytes(), &[0xAA, 0xBB]);
}
