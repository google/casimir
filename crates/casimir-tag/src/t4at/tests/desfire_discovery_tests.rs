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
fn desfire_get_version_returns_three_frames() {
    let mut world = T4atWorld::given_activated_unformatted_tag(64, &DEFAULT_UID_7B);
    world.when_data_received(1, 64, &CMD_DESFIRE_GET_VERSION);
    world.then_data_matches(&RESP_DESFIRE_HARDWARE_VERSION);
    world.when_data_received(1, 64, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&RESP_DESFIRE_SOFTWARE_VERSION);
    world.when_data_received(1, 64, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&RESP_DESFIRE_UID_FRAME);
}

#[test]
fn desfire_get_version_clamps_10_byte_uid_to_7_bytes() {
    let uid = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A];
    let mut world = T4atWorld::given_activated_unformatted_tag(70, &uid);
    world.when_data_received(1, 70, &CMD_DESFIRE_GET_VERSION);
    world.then_data_matches(&RESP_DESFIRE_HARDWARE_VERSION);
    world.when_data_received(1, 70, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&RESP_DESFIRE_SOFTWARE_VERSION);
    world.when_data_received(1, 70, &CMD_DESFIRE_ADDITIONAL_FRAME);
    let expected = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x91,
        0x00,
    ];
    world.then_data_matches(&expected);
}

#[test]
fn desfire_select_app_picc_aid_succeeds_on_unformatted_tag() {
    let mut world = T4atWorld::given_activated_unformatted_tag(64, &DEFAULT_UID_7B);
    world.when_data_received(1, 64, &CMD_DESFIRE_SELECT_PICC_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
}

#[test]
fn desfire_select_app_ndef_aid_on_unformatted_tag_returns_91a0() {
    let mut world = T4atWorld::given_activated_unformatted_tag(64, &DEFAULT_UID_7B);
    world.when_data_received(1, 64, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_APPLICATION_NOT_FOUND);
}

#[test]
fn desfire_select_app_ndef_aid_on_formatted_tag_succeeds() {
    let mut world = T4atWorld::given_activated_tag(65, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(1, 65, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);
}

#[test]
fn desfire_select_app_unknown_aid_returns_91a0() {
    let mut world = T4atWorld::given_activated_tag(65, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(
        1,
        65,
        &[CLA_DESFIRE, DESFIRE_INS_SELECT_APP, 0x00, 0x00, 0x03, 0xAA, 0xBB, 0xCC],
    );
    world.then_data_matches(&DESFIRE_SW_APPLICATION_NOT_FOUND);
}

#[test]
fn desfire_select_app_clears_selected_iso_file() {
    let mut world = T4atWorld::given_activated_tag(66, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(1, 66, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 66, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);

    world.when_data_received(1, 66, &CMD_DESFIRE_SELECT_PICC_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 66, &CMD_READ_CC_ALL);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
}

#[test]
fn desfire_select_app_with_empty_data_returns_917e() {
    let mut world = T4atWorld::given_activated_unformatted_tag(64, &DEFAULT_UID_7B);
    world.when_data_received(1, 64, &[CLA_DESFIRE, DESFIRE_INS_SELECT_APP, 0x00, 0x00]);
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);
}

#[test]
fn desfire_select_app_with_short_aid_returns_917e() {
    let mut world = T4atWorld::given_activated_unformatted_tag(64, &DEFAULT_UID_7B);
    world.when_data_received(
        1,
        64,
        &[CLA_DESFIRE, DESFIRE_INS_SELECT_APP, 0x00, 0x00, 0x02, 0x00, 0x00],
    );
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);
}

#[test]
fn session_reset_clears_desfire_get_version_chaining_step() {
    let mut world = T4atWorld::given_activated_unformatted_tag(64, &DEFAULT_UID_7B);
    world.when_data_received(1, 64, &CMD_DESFIRE_GET_VERSION);
    world.then_data_matches(&RESP_DESFIRE_HARDWARE_VERSION);

    world.when_deactivate_received(1, 64);
    world.when_activated(1, 64);
    world.when_data_received(1, 64, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&DESFIRE_SW_ILLEGAL_COMMAND_CODE);
}

#[test]
fn iso7816_apdu_resets_desfire_get_version_chaining_step() {
    let mut world = T4atWorld::given_activated_tag(65, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(1, 65, &CMD_DESFIRE_GET_VERSION);
    world.then_data_matches(&RESP_DESFIRE_HARDWARE_VERSION);

    world.when_data_received(1, 65, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);

    world.when_data_received(1, 65, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&DESFIRE_SW_ILLEGAL_COMMAND_CODE);
}

#[test]
fn desfire_get_version_interrupted_by_desfire_command_resets_step() {
    let mut world = T4atWorld::given_activated_tag(68, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(1, 68, &CMD_DESFIRE_GET_VERSION);
    world.then_data_matches(&RESP_DESFIRE_HARDWARE_VERSION);

    world.when_data_received(1, 68, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_data_received(1, 68, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&DESFIRE_SW_ILLEGAL_COMMAND_CODE);
}

#[test]
fn unsolicited_desfire_additional_frame_returns_911c() {
    let mut world = T4atWorld::given_activated_unformatted_tag(67, &DEFAULT_UID_7B);
    world.when_data_received(1, 67, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&DESFIRE_SW_ILLEGAL_COMMAND_CODE);
}

#[test]
fn malformed_desfire_additional_frame_resets_chaining_step() {
    let mut world = T4atWorld::given_activated_tag(69, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(1, 69, &CMD_DESFIRE_GET_VERSION);
    world.then_data_matches(&RESP_DESFIRE_HARDWARE_VERSION);

    let malformed_additional_frame =
        [CLA_DESFIRE, DESFIRE_INS_ADDITIONAL_FRAME, 0x00, 0x00, 0x01, 0xFF];
    world.when_data_received(1, 69, &malformed_additional_frame);
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);

    world.when_data_received(1, 69, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&DESFIRE_SW_ILLEGAL_COMMAND_CODE);
}

#[test]
fn malformed_lc_apdu_resets_desfire_chaining_step() {
    let mut world = T4atWorld::given_activated_tag(68, &DEFAULT_UID_7B, "Hello");
    world.when_data_received(1, 68, &CMD_DESFIRE_GET_VERSION);
    world.then_data_matches(&RESP_DESFIRE_HARDWARE_VERSION);

    let truncated_apdu_bad_lc = [CLA_DESFIRE, DESFIRE_INS_ADDITIONAL_FRAME, 0x00, 0x00, 0x05, 0x01];
    world.when_data_received(1, 68, &truncated_apdu_bad_lc);
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);

    world.when_data_received(1, 68, &CMD_DESFIRE_ADDITIONAL_FRAME);
    world.then_data_matches(&DESFIRE_SW_ILLEGAL_COMMAND_CODE);
}

#[test]
fn desfire_unsupported_ins_returns_911c() {
    let mut world = T4atWorld::given_activated_tag(205, &DEFAULT_UID_7B, "BadIns");
    world.when_data_received(1, 205, &[CLA_DESFIRE, 0xFF, 0x00, 0x00]);
    world.then_data_matches(&DESFIRE_SW_ILLEGAL_COMMAND_CODE);
}

#[test]
fn desfire_get_version_with_non_empty_data_returns_917e() {
    let mut world = T4atWorld::given_activated_unformatted_tag(214, &DEFAULT_UID_7B);
    let get_version_with_data = [CLA_DESFIRE, DESFIRE_INS_GET_VERSION, 0x00, 0x00, 0x01, 0xAA];
    world.when_data_received(1, 214, &get_version_with_data);
    world.then_data_matches(&DESFIRE_SW_LENGTH_ERROR);
}
