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
fn read_only_tag_rejects_desfire_create_application_with_919d() {
    let mut world = T4atWorld::given_read_only_tag(61, &DEFAULT_UID_7B, "Locked");
    world.when_activated(1, 61);
    world.when_data_received(1, 61, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_PERMISSION_DENIED);
}

#[test]
fn read_only_tag_rejects_desfire_write_data_with_919d() {
    let mut world = T4atWorld::given_read_only_tag(62, &DEFAULT_UID_7B, "Locked");
    world.when_activated(1, 62);
    world.when_desfire_write_data(1, 62, DESFIRE_FILE_NDEF_EV1, 0, &[0xFF]);
    world.then_data_matches(&DESFIRE_SW_PERMISSION_DENIED);
}

#[test]
fn iso7816_apdu_clears_desfire_formatting_in_progress_before_cc_lock() {
    let mut world = T4atWorld::given_activated_unformatted_tag(66, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 66);
    world.expect_desfire_cc_written(1, 66, true);

    world.when_data_received(1, 66, &CMD_SELECT_CC);
    world.then_data_matches(&SW_FILE_NOT_FOUND);

    world.when_desfire_write_data(1, 66, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
    assert!(!world.tag.is_formatted());
    assert!(!world.tag.is_read_only());
}

#[test]
fn apply_update_unformat_aborts_desfire_formatting() {
    let mut world = T4atWorld::given_activated_unformatted_tag(75, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 75);
    world.expect_desfire_cc_written(1, 75, false);
    world.tag.apply_update(&T4atUpdate { formatted: Some(false), ..Default::default() }).unwrap();

    world.when_desfire_write_data(1, 75, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
    assert!(!world.tag.is_formatted());
}

#[test]
fn desfire_ev1_formatting_cla_90_transitions_unformatted_tag_to_read_only() {
    let mut world = T4atWorld::given_activated_unformatted_tag(80, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 80);
    world.expect_desfire_cc_written(1, 80, true);
    world.when_desfire_write_data(1, 80, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x03, 0x11, 0x22, 0x33]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_formatted());
    assert!(world.tag.is_read_only());

    world.when_deactivate_received(1, 80);
    world.when_rats_received(2, 80);
    world.when_data_received(2, 80, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);
    world.when_data_received(2, 80, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_data_received(2, 80, &[CLA_STANDARD, INS_READ_BINARY, 0x00, 0x00, 0x05]);
    world.then_data_matches(&[0x00, 0x03, 0x11, 0x22, 0x33, 0x90, 0x00]);

    world.when_update_binary(2, 80, 0, &[0x00, 0x01, 0xFF]);
    world.then_data_matches(&SW_CONDITIONS_NOT_SATISFIED);
}

#[test]
fn aborted_desfire_ndef_write_then_apply_update_formatted_true_reads_empty_ndef() {
    let mut world = T4atWorld::given_activated_unformatted_tag(88, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 88);
    world.when_desfire_write_data(
        1,
        88,
        DESFIRE_FILE_NDEF_EV1,
        0,
        &[0x00, 0x05, 0x11, 0x22, 0x33, 0x44, 0x55],
    );
    world.then_data_matches(&DESFIRE_SW_OK);

    world.tag.apply_update(&T4atUpdate { formatted: Some(true), ..Default::default() }).unwrap();

    world.when_data_received(1, 88, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 88, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 88, &CMD_READ_NLEN);
    world.then_data_matches(&[0x00, 0x00, 0x90, 0x00]);
    assert_eq!(world.tag.live_ndef_bytes(), []);
}

#[test]
fn apply_update_read_only_clears_desfire_formatting() {
    let mut world = T4atWorld::given_activated_unformatted_tag(84, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 84);
    world.expect_desfire_cc_written(1, 84, false);

    world.tag.apply_update(&T4atUpdate { read_only: Some(true), ..Default::default() }).unwrap();
    assert!(!world.tag.is_formatted());
    assert!(world.tag.is_read_only());

    world.tag.apply_update(&T4atUpdate { read_only: Some(false), ..Default::default() }).unwrap();

    world.when_desfire_write_data(1, 84, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
    assert!(!world.tag.is_formatted());
}

#[test]
fn desfire_cc_write_with_invalid_write_access_byte_during_staging_returns_919d() {
    let mut world = T4atWorld::given_activated_unformatted_tag(86, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 86);

    world.when_desfire_write_data(1, 86, DESFIRE_FILE_CC_EV1, CC_WRITE_ACCESS_OFFSET, &[0x42]);
    world.then_data_matches(&DESFIRE_SW_PERMISSION_DENIED);

    world.when_desfire_write_data(1, 86, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
    assert!(!world.tag.is_read_only());
}

#[test]
fn formatted_tag_locked_via_desfire_cc_rejects_same_session_ndef_write() {
    let mut world = T4atWorld::given_activated_tag(112, &DEFAULT_UID_7B, "Test");
    world.when_data_received(1, 112, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_desfire_write_data(
        1,
        112,
        DESFIRE_FILE_CC_EV1,
        CC_WRITE_ACCESS_OFFSET,
        &[CC_ACCESS_DISABLED],
    );
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_read_only());

    world.when_desfire_write_data(1, 112, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xAA]);
    world.then_data_matches(&DESFIRE_SW_PERMISSION_DENIED);
}

#[test]
fn unformatted_tag_rejects_zero_byte_desfire_write_data() {
    let mut world = T4atWorld::given_activated_unformatted_tag(113, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 113);

    let zero_byte_write = [
        CLA_DESFIRE,
        DESFIRE_INS_WRITE_DATA,
        0x00,
        0x00,
        0x07,
        DESFIRE_FILE_CC_EV1,
        u8::try_from(CC_WRITE_ACCESS_OFFSET).unwrap(),
        0x00,
        0x00,
        0x00,
        0x00,
        0x00,
    ];
    world.when_data_received(1, 113, &zero_byte_write);
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);
    assert!(!world.tag.is_formatted());
}

#[test]
fn aborted_desfire_cc_lock_does_not_latch_read_only_on_deactivation() {
    let mut world = T4atWorld::given_activated_unformatted_tag(89, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 89);
    world.expect_desfire_cc_written(1, 89, true);

    world.when_deactivate_received(1, 89);
    assert!(!world.tag.is_read_only());
    assert!(!world.tag.is_formatted());
}

#[test]
fn desfire_multi_chunk_ndef_write_after_read_only_cc_completes_on_final_chunk() {
    let mut world = T4atWorld::given_activated_unformatted_tag(120, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 120);
    world.expect_desfire_cc_written(1, 120, true);

    let chunk1 = [0x00, 0x14, 1, 2, 3, 4, 5, 6, 7, 8];
    world.when_desfire_write_data(1, 120, DESFIRE_FILE_NDEF_EV1, 0, &chunk1);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());
    assert!(!world.tag.is_read_only());

    let chunk2 = [9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20];
    world.when_desfire_write_data(1, 120, DESFIRE_FILE_NDEF_EV1, 10, &chunk2);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_formatted());
    assert!(world.tag.is_read_only());

    world.when_desfire_write_data(1, 120, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xBB]);
    world.then_data_matches(&DESFIRE_SW_PERMISSION_DENIED);
}

#[test]
fn desfire_ndef_body_written_before_nlen_completes_formatting() {
    let mut world = T4atWorld::given_activated_unformatted_tag(121, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 121);
    world.expect_desfire_cc_written(1, 121, false);

    let body = [1, 2, 3, 4, 5];
    world.when_desfire_write_data(1, 121, DESFIRE_FILE_NDEF_EV1, 2, &body);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());

    let nlen = [0x00, 0x05];
    world.when_desfire_write_data(1, 121, DESFIRE_FILE_NDEF_EV1, 0, &nlen);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_formatted());
    assert_eq!(world.tag.live_ndef_bytes(), &body);
}

#[test]
fn desfire_partial_cc_write_does_not_commit_formatting_until_full_cc_written() {
    let mut world = T4atWorld::given_activated_unformatted_tag(122, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 122);

    world.when_desfire_write_data(
        1,
        122,
        DESFIRE_FILE_CC_EV1,
        CC_WRITE_ACCESS_OFFSET,
        &[CC_ACCESS_GRANTED],
    );
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_desfire_write_data(1, 122, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());

    world.expect_desfire_cc_written(1, 122, false);
    assert!(world.tag.is_formatted());
}

#[test]
fn desfire_write_data_with_short_header_returns_917e() {
    let mut world = T4atWorld::given_activated_tag(202, &DEFAULT_UID_7B, "ShortHeader");
    world.when_data_received(1, 202, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(
        1,
        202,
        &[
            CLA_DESFIRE,
            DESFIRE_INS_WRITE_DATA,
            0x00,
            0x00,
            0x06,
            DESFIRE_FILE_NDEF_EV1,
            0x00,
            0x00,
            0x00,
            0x01,
            0x00,
        ],
    );
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);
}

#[test]
fn desfire_write_data_with_mismatched_declared_length_returns_917e() {
    let mut world = T4atWorld::given_activated_tag(203, &DEFAULT_UID_7B, "LenMismatch");
    world.when_data_received(1, 203, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(
        1,
        203,
        &[
            CLA_DESFIRE,
            DESFIRE_INS_WRITE_DATA,
            0x00,
            0x00,
            0x09,
            DESFIRE_FILE_NDEF_EV1,
            0x00,
            0x00,
            0x00,
            0x01,
            0x00,
            0x00,
            0xAA,
            0xBB,
        ],
    );
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);
}

#[test]
fn desfire_write_data_unknown_file_returns_91f0() {
    let mut world = T4atWorld::given_activated_tag(204, &DEFAULT_UID_7B, "UnknownFile");
    world.when_data_received(1, 204, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_desfire_write_data(1, 204, 0x03, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

#[test]
fn desfire_gapped_ndef_chunk_does_not_complete_formatting() {
    let mut world = T4atWorld::given_activated_unformatted_tag(211, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 211);
    world.expect_desfire_cc_written(1, 211, false);

    world.when_desfire_write_data(1, 211, DESFIRE_FILE_NDEF_EV1, 3, &[0xAA, 0xBB]);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_desfire_write_data(1, 211, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x03]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());
}

#[test]
fn desfire_partial_nlen_header_writes_complete_only_after_both_bytes() {
    let mut world = T4atWorld::given_activated_unformatted_tag(123, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 123);
    world.expect_desfire_cc_written(1, 123, false);

    world.when_desfire_write_data(1, 123, DESFIRE_FILE_NDEF_EV1, 0, &[0x00]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());

    world.when_desfire_write_data(1, 123, DESFIRE_FILE_NDEF_EV1, 1, &[0x00]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_formatted());
    assert_eq!(world.tag.live_ndef_bytes(), []);
}

#[test]
fn desfire_error_aborts_in_progress_formatting_across_retry() {
    let mut world = T4atWorld::given_activated_unformatted_tag(214, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 214);
    world.expect_desfire_cc_written(1, 214, true);

    world.when_desfire_write_data(1, 214, 0x03, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);

    world.when_desfire_write_data(1, 214, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);

    world.expect_desfire_application_and_files_created(1, 214);
    world.when_desfire_write_data(1, 214, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());
    assert!(!world.tag.is_read_only());
}

#[test]
fn malformed_apdu_aborts_in_progress_desfire_formatting() {
    let mut world = T4atWorld::given_activated_unformatted_tag(213, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 213);
    world.expect_desfire_cc_written(1, 213, true);

    world.when_data_received(1, 213, &[CLA_DESFIRE, DESFIRE_INS_WRITE_DATA, 0x00]);
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);

    world.when_desfire_write_data(1, 213, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
    assert!(!world.tag.is_formatted());
    assert!(!world.tag.is_read_only());
}

#[test]
fn aborted_ndef_header_requires_new_ndef_header_on_reformat() {
    let mut world = T4atWorld::given_activated_unformatted_tag(216, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 216);
    world.when_desfire_write_data(1, 216, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xAA]);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 216, &CMD_SELECT_CC);
    world.then_data_matches(&SW_FILE_NOT_FOUND);

    world.expect_desfire_application_and_files_created(1, 216);
    world.expect_desfire_cc_written(1, 216, false);
    world.when_desfire_write_data(1, 216, DESFIRE_FILE_NDEF_EV1, 2, &[0xBB]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());
}

#[test]
fn aborted_ndef_body_requires_new_ndef_body_on_reformat() {
    let mut world = T4atWorld::given_activated_unformatted_tag(217, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 217);
    world.when_desfire_write_data(1, 217, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xAA]);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 217, &CMD_SELECT_CC);
    world.then_data_matches(&SW_FILE_NOT_FOUND);

    world.expect_desfire_application_and_files_created(1, 217);
    world.expect_desfire_cc_written(1, 217, false);
    world.when_desfire_write_data(1, 217, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());
}

#[test]
fn desfire_ev1_rw_t4t_replay_formats_tag_and_allows_cc_readback() {
    const AOSP_EV1_CC_BYTES: [u8; CC_FILE_LEN] =
        [0x00, 0x0F, 0x20, 0x00, 0x3B, 0x00, 0x34, 0x04, 0x06, 0xE1, 0x04, 0x10, 0x00, 0x00, 0x00];
    let mut world = T4atWorld::given_activated_unformatted_tag(218, &DEFAULT_UID_7B);
    world.when_data_received(1, 218, &CMD_DESFIRE_GET_VERSION);
    world.then_data_matches(&RESP_DESFIRE_HARDWARE_VERSION);
    world.when_data_received(1, 218, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&RESP_DESFIRE_SOFTWARE_VERSION);
    world.when_data_received(1, 218, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&RESP_DESFIRE_UID_FRAME);
    world.expect_desfire_application_and_files_created(1, 218);
    world.when_desfire_write_data(1, 218, DESFIRE_FILE_CC_EV1, 0, &AOSP_EV1_CC_BYTES);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_desfire_write_data(1, 218, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_formatted());
    assert!(!world.tag.is_read_only());

    world.when_data_received(1, 218, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 218, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 218, &CMD_READ_CC_ALL);
    let expected_cc = [&AOSP_EV1_CC_BYTES[..], &SW_OK].concat();
    world.then_data_matches(&expected_cc);
}

#[test]
fn desfire_write_data_at_end_offset_returns_91be() {
    let mut world = T4atWorld::given_activated_unformatted_tag(219, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 219);

    world.when_desfire_write_data(1, 219, DESFIRE_FILE_CC_EV1, CC_FILE_LEN, &[0xAA]);
    world.then_data_matches(&DESFIRE_SW_BOUNDARY_ERROR);
    assert!(!world.tag.is_formatted());
    world.when_desfire_write_data(1, 219, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

#[test]
fn desfire_write_data_overflowing_file_bounds_returns_91be() {
    let mut world = T4atWorld::given_activated_unformatted_tag(220, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 220);

    world.when_desfire_write_data(
        1,
        220,
        DESFIRE_FILE_NDEF_EV1,
        MAX_T4AT_NDEF_FILE_CAPACITY - 1,
        &[0xAA, 0xBB],
    );
    world.then_data_matches(&DESFIRE_SW_BOUNDARY_ERROR);
    assert!(!world.tag.is_formatted());
    world.when_desfire_write_data(1, 220, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

fn assert_create_app_reply(rf_id: u16, cmd: &[u8], expected: &[u8]) {
    let mut world = T4atWorld::given_activated_unformatted_tag(rf_id, &DEFAULT_UID_7B);
    world.when_data_received(1, rf_id, cmd);
    world.then_data_matches(expected);
}

fn assert_after_create_app(rf_id: u16, extra_setup: &[&[u8]], cmd: &[u8], expected: &[u8]) {
    let mut world = T4atWorld::given_activated_unformatted_tag(rf_id, &DEFAULT_UID_7B);
    world.when_data_received(1, rf_id, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, rf_id, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    for pkt in extra_setup {
        world.when_data_received(1, rf_id, pkt);
        world.then_data_matches(&DESFIRE_SW_OK);
    }
    world.when_data_received(1, rf_id, cmd);
    world.then_data_matches(expected);
}

#[test]
fn desfire_create_application_invalid_length_returns_917e() {
    let cmd = [CLA_DESFIRE, DESFIRE_INS_CREATE_APPLICATION, 0, 0, 6, 1, 0, 0, 0xF, 0x21, 5];
    assert_create_app_reply(221, &cmd, &DESFIRE_SW_LENGTH_ERROR);
}

#[test]
fn desfire_create_application_extra_bytes_without_iso_bit_returns_919e() {
    let cmd = [CLA_DESFIRE, DESFIRE_INS_CREATE_APPLICATION, 0, 0, 7, 1, 0, 0, 0xF, 0x01, 5, 0xE1];
    assert_create_app_reply(222, &cmd, &DESFIRE_SW_PARAMETER_ERROR);
}

#[test]
fn desfire_create_application_picc_aid_returns_91de() {
    let cmd = [CLA_DESFIRE, DESFIRE_INS_CREATE_APPLICATION, 0, 0, 5, 0, 0, 0, 0xF, 0x01];
    assert_create_app_reply(223, &cmd, &DESFIRE_SW_DUPLICATE_ERROR);
}

#[test]
fn desfire_create_application_unknown_aid_returns_919e() {
    let cmd = [CLA_DESFIRE, DESFIRE_INS_CREATE_APPLICATION, 0, 0, 5, 2, 0, 0, 0xF, 0x01];
    assert_create_app_reply(224, &cmd, &DESFIRE_SW_PARAMETER_ERROR);
}

#[test]
fn desfire_create_application_on_formatted_tag_returns_91de() {
    let mut world = T4atWorld::given_activated_tag(225, &DEFAULT_UID_7B, "Formatted");
    world.when_data_received(1, 225, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_DUPLICATE_ERROR);
}

#[test]
fn desfire_create_application_over_max_ext_length_returns_917e() {
    let mut cmd = [0u8; 29];
    cmd[..5].copy_from_slice(&[CLA_DESFIRE, DESFIRE_INS_CREATE_APPLICATION, 0, 0, 24]);
    cmd[5..10].copy_from_slice(&[1, 0, 0, 0x0F, 0x21]);
    assert_create_app_reply(254, &cmd, &DESFIRE_SW_LENGTH_ERROR);
}

#[test]
fn desfire_create_application_mid_format_retry_resets_progress_and_stale_bytes() {
    let mut world = T4atWorld::given_activated_unformatted_tag(226, &DEFAULT_UID_7B);
    world.expect_desfire_application_and_files_created(1, 226);
    world.expect_desfire_cc_written(1, 226, true);
    world.when_desfire_write_data(1, 226, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x03, 0xAA, 0xCC]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());

    world.expect_desfire_application_and_files_created(1, 226);
    world.expect_desfire_cc_written(1, 226, false);
    world.when_desfire_write_data(1, 226, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(!world.tag.is_formatted());

    world.when_desfire_write_data(1, 226, DESFIRE_FILE_NDEF_EV1, 2, &[0xBB]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_formatted());
    assert!(!world.tag.is_read_only());
    assert_eq!(world.tag.live_ndef_bytes(), &[0xBB]);

    world.when_data_received(1, 226, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 226, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 226, &[CLA_STANDARD, INS_READ_BINARY, 0x00, 0x00, 0x04]);
    world.then_data_matches(&[0x00, 0x01, 0xBB, 0x00, 0x90, 0x00]);
}

#[test]
fn desfire_create_data_file_before_create_application_returns_91a0() {
    assert_create_app_reply(227, &CMD_DESFIRE_CREATE_CC_FILE, &DESFIRE_SW_APPLICATION_NOT_FOUND);
}

#[test]
fn desfire_create_data_file_invalid_length_returns_917e() {
    let cmd = [CLA_DESFIRE, DESFIRE_INS_CREATE_DATA_FILE, 0, 0, 8, 1, 0, 0, 0, 0, 0xF, 0, 0];
    assert_after_create_app(228, &[], &cmd, &DESFIRE_SW_LENGTH_ERROR);
}

#[test]
fn desfire_create_data_file_unknown_file_no_returns_919e() {
    let cmd = [CLA_DESFIRE, DESFIRE_INS_CREATE_DATA_FILE, 0, 0, 7, 3, 0, 0, 0, 0xF, 0, 0];
    assert_after_create_app(229, &[], &cmd, &DESFIRE_SW_PARAMETER_ERROR);
}

#[test]
fn desfire_create_data_file_wrong_cc_size_returns_919e() {
    let cmd = [CLA_DESFIRE, DESFIRE_INS_CREATE_DATA_FILE, 0, 0, 7, 1, 0, 0, 0, 0xE, 0, 0];
    assert_after_create_app(230, &[], &cmd, &DESFIRE_SW_PARAMETER_ERROR);
}

#[test]
fn desfire_create_data_file_wrong_ndef_size_returns_919e() {
    let cmd = [CLA_DESFIRE, DESFIRE_INS_CREATE_DATA_FILE, 0, 0, 7, 2, 0, 0, 0, 1, 0, 0];
    assert_after_create_app(231, &[], &cmd, &DESFIRE_SW_PARAMETER_ERROR);
}

#[test]
fn desfire_create_data_file_oversized_ndef_returns_919e() {
    let cmd = [
        CLA_DESFIRE,
        DESFIRE_INS_CREATE_DATA_FILE,
        0,
        0,
        7,
        DESFIRE_FILE_NDEF_EV1,
        0,
        0,
        0,
        0x01,
        0x10,
        0x00,
    ];
    assert_after_create_app(255, &[], &cmd, &DESFIRE_SW_PARAMETER_ERROR);
}

#[test]
fn desfire_create_data_file_on_read_only_tag_returns_919d() {
    let mut world = T4atWorld::given_read_only_tag(256, &DEFAULT_UID_7B, "Locked");
    world.when_activated(1, 256);
    world.when_data_received(1, 256, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 256, &CMD_DESFIRE_CREATE_CC_FILE);
    world.then_data_matches(&DESFIRE_SW_PERMISSION_DENIED);
}

#[test]
fn desfire_create_data_file_short_7_byte_payload_allows_formatting() {
    let mut world = T4atWorld::given_activated_unformatted_tag(232, &DEFAULT_UID_7B);
    let app = [CLA_DESFIRE, DESFIRE_INS_CREATE_APPLICATION, 0, 0, 5, 1, 0, 0, 0xF, 0x01];
    let cc = [CLA_DESFIRE, DESFIRE_INS_CREATE_DATA_FILE, 0, 0, 7, 1, 0, 0xEE, 0xEE, 0x0F, 0, 0];
    let ndef = [CLA_DESFIRE, DESFIRE_INS_CREATE_DATA_FILE, 0, 0, 7, 2, 0, 0xEE, 0xEE, 0, 0x10, 0];
    for cmd in [&app[..], &CMD_DESFIRE_SELECT_APP[..], &cc[..], &ndef[..]] {
        world.when_data_received(1, 232, cmd);
        world.then_data_matches(&DESFIRE_SW_OK);
    }
    world.expect_desfire_cc_written(1, 232, false);
    world.when_desfire_write_data(1, 232, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_formatted());
}

#[test]
fn desfire_create_data_file_duplicate_cc_returns_91de() {
    let cc = &CMD_DESFIRE_CREATE_CC_FILE;
    assert_after_create_app(233, &[cc], cc, &DESFIRE_SW_DUPLICATE_ERROR);
}

#[test]
fn desfire_create_data_file_duplicate_ndef_returns_91de() {
    let ndef = &CMD_DESFIRE_CREATE_NDEF_FILE;
    assert_after_create_app(234, &[ndef], ndef, &DESFIRE_SW_DUPLICATE_ERROR);
}

#[test]
fn desfire_create_data_file_on_formatted_tag_returns_91de() {
    let mut world = T4atWorld::given_activated_tag(235, &DEFAULT_UID_7B, "Formatted");
    world.when_data_received(1, 235, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 235, &CMD_DESFIRE_CREATE_CC_FILE);
    world.then_data_matches(&DESFIRE_SW_DUPLICATE_ERROR);
}

#[test]
fn desfire_mid_format_duplicate_create_data_file_preserves_progress() {
    let mut world = T4atWorld::given_activated_unformatted_tag(257, &DEFAULT_UID_7B);
    world.when_data_received(1, 257, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 257, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 257, &CMD_DESFIRE_CREATE_CC_FILE);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 257, &CMD_DESFIRE_CREATE_CC_FILE);
    world.then_data_matches(&DESFIRE_SW_DUPLICATE_ERROR);
    world.when_data_received(1, 257, &CMD_DESFIRE_CREATE_NDEF_FILE);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 257, &CMD_DESFIRE_CREATE_NDEF_FILE);
    world.then_data_matches(&DESFIRE_SW_DUPLICATE_ERROR);

    world.expect_desfire_cc_written(1, 257, false);
    world.when_desfire_write_data(1, 257, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_formatted());
}

#[test]
fn desfire_write_data_cc_before_create_data_file_returns_91f0() {
    let mut world = T4atWorld::given_activated_unformatted_tag(236, &DEFAULT_UID_7B);
    world.when_data_received(1, 236, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 236, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_desfire_write_data(1, 236, DESFIRE_FILE_CC_EV1, 0, &T4atTag::build_cc_file(false));
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

#[test]
fn desfire_write_data_ndef_before_create_data_file_returns_91f0() {
    let mut world = T4atWorld::given_activated_unformatted_tag(237, &DEFAULT_UID_7B);
    world.when_data_received(1, 237, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 237, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 237, &CMD_DESFIRE_CREATE_CC_FILE);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_desfire_write_data(1, 237, DESFIRE_FILE_NDEF_EV1, 0, &NDEF_FILE_EMPTY_NLEN);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

fn expect_desfire_files_created_with_ndef_size(rf_id: u16, ndef_size: u16) -> T4atWorld {
    let mut world = T4atWorld::given_activated_unformatted_tag(rf_id, &DEFAULT_UID_7B);
    let [s0, s1] = ndef_size.to_le_bytes();
    let create_ndef = [
        CLA_DESFIRE,
        DESFIRE_INS_CREATE_DATA_FILE,
        0x00,
        0x00,
        0x09,
        DESFIRE_FILE_NDEF_EV1,
        0x04,
        0xE1,
        0x00,
        0xEE,
        0xEE,
        s0,
        s1,
        0x00,
        0x00,
    ];
    for cmd in [
        &CMD_DESFIRE_CREATE_APPLICATION[..],
        &CMD_DESFIRE_SELECT_APP[..],
        &CMD_DESFIRE_CREATE_CC_FILE[..],
        &create_ndef[..],
    ] {
        world.when_data_received(1, rf_id, cmd);
        world.then_data_matches(&DESFIRE_SW_OK);
    }
    world
}

fn expect_desfire_tag_formatted_with_ndef_size(
    rf_id: u16,
    ndef_size: u16,
    initial_ndef: &[u8],
) -> T4atWorld {
    let mut world = expect_desfire_files_created_with_ndef_size(rf_id, ndef_size);
    world.expect_desfire_cc_written(1, rf_id, false);
    world.when_desfire_write_data(1, rf_id, DESFIRE_FILE_NDEF_EV1, 0, initial_ndef);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert!(world.tag.is_formatted());
    world
}

#[test]
fn desfire_smaller_ndef_file_size_rejects_out_of_bounds_desfire_write_with_91be() {
    let mut world = expect_desfire_files_created_with_ndef_size(238, 16);
    world.when_desfire_write_data(1, 238, DESFIRE_FILE_NDEF_EV1, 15, &[0xAA, 0xBB]);
    world.then_data_matches(&DESFIRE_SW_BOUNDARY_ERROR);
}

#[test]
fn desfire_smaller_ndef_file_size_rejects_post_format_desfire_write_with_91be() {
    let mut world = expect_desfire_tag_formatted_with_ndef_size(249, 16, &[0x00, 0x02, 0x11, 0x22]);
    world.when_data_received(1, 249, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_desfire_write_data(1, 249, DESFIRE_FILE_NDEF_EV1, 15, &[0xAA, 0xBB]);
    world.then_data_matches(&DESFIRE_SW_BOUNDARY_ERROR);
}

#[test]
fn desfire_smaller_ndef_file_size_enforces_iso_read_binary_bounds() {
    let mut world = expect_desfire_tag_formatted_with_ndef_size(239, 16, &[0x00, 0x02, 0x11, 0x22]);
    world.when_data_received(1, 239, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 239, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);

    world.when_data_received(1, 239, &[CLA_STANDARD, INS_READ_BINARY, 0x00, 0x10, 0x01]);
    world.then_data_matches(&SW_WRONG_P1P2);

    world.when_data_received(1, 239, &[CLA_STANDARD, INS_READ_BINARY, 0x00, 0x00, 0x20]);
    let expected_read = [&[0x00, 0x02, 0x11, 0x22][..], &[0u8; 12], &SW_OK].concat();
    world.then_data_matches(&expected_read);
}

#[test]
fn desfire_smaller_ndef_file_size_enforces_iso_update_binary_bounds() {
    let mut world = expect_desfire_tag_formatted_with_ndef_size(245, 16, &[0x00, 0x02, 0x11, 0x22]);
    world.when_data_received(1, 245, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 245, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);

    world.when_update_binary(1, 245, 16, &[0xAA]);
    world.then_data_matches(&SW_WRONG_P1P2);
    world.when_update_binary(1, 245, 15, &[0xAA, 0xBB]);
    world.then_data_matches(&SW_WRONG_LENGTH);
}

#[test]
fn desfire_smaller_ndef_file_size_enforces_apply_update_capacity() {
    let mut world = expect_desfire_tag_formatted_with_ndef_size(246, 16, &[0x00, 0x02, 0x11, 0x22]);
    let err = world
        .tag
        .apply_update(&T4atUpdate { ndef_message: Some(&[0x55; 15]), ..Default::default() })
        .unwrap_err();
    assert_eq!(err, T4atError::NdefTooLarge { len_bytes: 15, max_bytes: 14 });
}

#[test]
fn desfire_create_data_file_without_select_app_returns_91a0() {
    let mut world = T4atWorld::given_activated_unformatted_tag(240, &DEFAULT_UID_7B);
    world.when_data_received(1, 240, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 240, &CMD_DESFIRE_CREATE_CC_FILE);
    world.then_data_matches(&DESFIRE_SW_APPLICATION_NOT_FOUND);
}

#[test]
fn desfire_create_data_file_after_selecting_picc_returns_91a0() {
    let mut world = T4atWorld::given_activated_unformatted_tag(241, &DEFAULT_UID_7B);
    world.when_data_received(1, 241, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 241, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 241, &CMD_DESFIRE_SELECT_PICC_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 241, &CMD_DESFIRE_CREATE_CC_FILE);
    world.then_data_matches(&DESFIRE_SW_APPLICATION_NOT_FOUND);
}

#[test]
fn desfire_write_data_without_select_app_returns_91f0() {
    let mut world = T4atWorld::given_activated_tag(242, &DEFAULT_UID_7B, "NoSelect");
    world.when_desfire_write_data(1, 242, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xAA]);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

#[test]
fn desfire_write_data_after_selecting_picc_returns_91f0() {
    let mut world = T4atWorld::given_activated_tag(243, &DEFAULT_UID_7B, "PiccSelected");
    world.when_data_received(1, 243, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 243, &CMD_DESFIRE_SELECT_PICC_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_desfire_write_data(1, 243, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xAA]);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

#[test]
fn desfire_selected_app_resets_on_session_deactivation() {
    let mut world = T4atWorld::given_activated_tag(244, &DEFAULT_UID_7B, "ResetApp");
    world.when_data_received(1, 244, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_deactivate_received(1, 244);
    world.when_activated(1, 244);
    world.when_desfire_write_data(1, 244, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xAA]);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

#[test]
fn desfire_unformat_resets_smaller_ndef_file_size_to_full_capacity() {
    let mut world = expect_desfire_tag_formatted_with_ndef_size(247, 16, &[0x00, 0x02, 0x11, 0x22]);
    world.tag.apply_update(&T4atUpdate { formatted: Some(false), ..Default::default() }).unwrap();

    let payload = [0x55; 100];
    world
        .tag
        .apply_update(&T4atUpdate {
            formatted: Some(true),
            ndef_message: Some(&payload),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(world.tag.live_ndef_bytes(), &payload);
}

#[test]
fn desfire_reformat_on_formatted_tag_keeps_app_selected_after_duplicate_file_error() {
    let mut world = T4atWorld::given_activated_tag(248, &DEFAULT_UID_7B, "AlreadyFormatted");
    world.when_data_received(1, 248, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_DUPLICATE_ERROR);
    world.when_data_received(1, 248, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 248, &CMD_DESFIRE_CREATE_CC_FILE);
    world.then_data_matches(&DESFIRE_SW_DUPLICATE_ERROR);
    world.when_data_received(1, 248, &CMD_DESFIRE_CREATE_NDEF_FILE);
    world.then_data_matches(&DESFIRE_SW_DUPLICATE_ERROR);

    world.when_desfire_write_data(1, 248, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x02, 0xCA, 0xFE]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert_eq!(world.tag.live_ndef_bytes(), &[0xCA, 0xFE]);
}

#[test]
fn iso7816_apdu_clears_selected_desfire_app_on_formatted_tag() {
    let mut world = T4atWorld::given_activated_tag(250, &DEFAULT_UID_7B, "IsoResetApp");
    world.when_data_received(1, 250, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 250, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);

    world.when_desfire_write_data(1, 250, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xAA]);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

#[test]
fn malformed_apdu_clears_selected_desfire_app_on_formatted_tag() {
    let mut world = T4atWorld::given_activated_tag(251, &DEFAULT_UID_7B, "MalformedResetApp");
    world.when_data_received(1, 251, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 251, &[CLA_STANDARD, INS_SELECT, 0x00]);
    world.then_data_matches(&SW_WRONG_LENGTH);

    world.when_desfire_write_data(1, 251, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xAA]);
    world.then_data_matches(&DESFIRE_SW_FILE_NOT_FOUND);
}

#[test]
fn malformed_desfire_apdu_preserves_selected_desfire_app_on_formatted_tag() {
    let mut world = T4atWorld::given_activated_tag(253, &DEFAULT_UID_7B, "MalformedDesfire");
    world.when_data_received(1, 253, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(
        1,
        253,
        &[CLA_DESFIRE, DESFIRE_INS_WRITE_DATA, 0x00, 0x00, 0x05, 0x02],
    );
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);

    world.when_desfire_write_data(1, 253, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x02, 0xBE, 0xEF]);
    world.then_data_matches(&DESFIRE_SW_OK);
    assert_eq!(world.tag.live_ndef_bytes(), &[0xBE, 0xEF]);
}

#[test]
fn desfire_create_application_mid_format_retry_resets_selected_app_to_picc() {
    let mut world = T4atWorld::given_activated_unformatted_tag(252, &DEFAULT_UID_7B);
    world.when_data_received(1, 252, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_OK);
    world.when_data_received(1, 252, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 252, &CMD_DESFIRE_CREATE_APPLICATION);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 252, &CMD_DESFIRE_CREATE_CC_FILE);
    world.then_data_matches(&DESFIRE_SW_APPLICATION_NOT_FOUND);
}
