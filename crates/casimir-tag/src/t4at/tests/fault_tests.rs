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
fn fault_trigger_on_next_apdu_drops_rf_link_loss_on_first_apdu() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(97, true, "Hello", FaultTrigger::OnNextApdu);

    world.when_data_received(1, 97, &CMD_SELECT_AID_V2);

    world.then_deactivate_notification_matches(97, 1, rf::DeactivateReason::RfLinkLoss);
    assert!(!world.tag.is_visible());
    assert_eq!(world.tag.active_reader(), None);
}

#[test]
fn fault_trigger_on_first_write_allows_reads_and_aborts_update_binary_without_mutating_ndef() {
    let mut world = T4atWorld::given_tag_with_fault_trigger(
        98,
        true,
        "FaultTrigger",
        FaultTrigger::OnFirstWrite,
    );
    let expected_ndef = ndef_text("FaultTrigger");

    world.when_data_received(1, 98, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 98, &CMD_READ_NLEN);
    world.then_data_ends_with(&SW_OK);
    assert!(world.tag.is_visible());

    world.when_update_binary(1, 98, 0, &[0x00, 0x01, 0xAA]);

    world.then_deactivate_notification_matches(98, 1, rf::DeactivateReason::RfLinkLoss);
    assert!(!world.tag.is_visible());
    assert_eq!(world.tag.active_reader(), None);
    assert_eq!(world.tag.live_ndef_bytes(), expected_ndef.as_slice());
}

#[test]
fn fault_trigger_on_first_write_ignores_proprietary_cla_0x80_update_binary() {
    let mut world = T4atWorld::given_tag_with_fault_trigger(
        101,
        true,
        "FaultTrigger",
        FaultTrigger::OnFirstWrite,
    );
    let expected_ndef = ndef_text("FaultTrigger");
    world.when_data_received(1, 101, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);

    world.when_data_received(
        1,
        101,
        &[0x80, INS_UPDATE_BINARY, 0x00, 0x00, 0x03, 0x00, 0x01, 0xBB],
    );

    world.then_data_matches(&SW_CLA_NOT_SUPPORTED);
    assert!(world.tag.is_visible());
    assert_eq!(world.tag.fault_trigger(), FaultTrigger::OnFirstWrite);
    assert_eq!(world.tag.live_ndef_bytes(), expected_ndef.as_slice());
}

#[test]
fn fault_trigger_on_first_write_drops_on_desfire_create_application() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(102, false, "", FaultTrigger::OnFirstWrite);

    world.when_data_received(1, 102, &CMD_DESFIRE_GET_VERSION);
    world.then_data_matches(&RESP_DESFIRE_HARDWARE_VERSION);

    world.when_data_received(1, 102, &CMD_DESFIRE_CREATE_APPLICATION);

    world.then_deactivate_notification_matches(102, 1, rf::DeactivateReason::RfLinkLoss);
    assert!(!world.tag.is_visible());
    assert!(!world.tag.is_formatted());
}

#[test]
fn fault_trigger_on_first_write_drops_on_desfire_create_data_file() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(109, false, "", FaultTrigger::OnFirstWrite);

    world.when_data_received(1, 109, &CMD_DESFIRE_CREATE_CC_FILE);

    world.then_deactivate_notification_matches(109, 1, rf::DeactivateReason::RfLinkLoss);
    assert!(!world.tag.is_visible());
    assert!(!world.tag.is_formatted());
}

#[test]
fn fault_trigger_on_first_write_drops_on_desfire_write_data_without_mutating_ndef() {
    let mut world = T4atWorld::given_tag_with_fault_trigger(
        103,
        true,
        "FaultTrigger",
        FaultTrigger::OnFirstWrite,
    );
    let expected_ndef = ndef_text("FaultTrigger");

    world.when_data_received(1, 103, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_desfire_write_data(1, 103, DESFIRE_FILE_NDEF_EV1, 0, &[0x00, 0x01, 0xFF]);

    world.then_deactivate_notification_matches(103, 1, rf::DeactivateReason::RfLinkLoss);
    assert!(!world.tag.is_visible());
    assert_eq!(world.tag.live_ndef_bytes(), expected_ndef.as_slice());
}

#[test]
fn fault_trigger_after_n_apdus_drops_after_threshold() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(99, true, "Hello", FaultTrigger::AfterNApdus(2));

    world.when_data_received(1, 99, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    assert!(world.tag.is_visible());

    world.when_data_received(1, 99, &CMD_READ_CC_ALL);
    world.then_data_ends_with(&SW_OK);
    assert!(world.tag.is_visible());

    world.when_data_received(1, 99, &CMD_SELECT_NDEF);

    world.then_deactivate_notification_matches(99, 1, rf::DeactivateReason::RfLinkLoss);
    assert!(!world.tag.is_visible());
    assert_eq!(world.tag.active_reader(), None);
}

#[test]
fn fault_trigger_on_first_write_disarms_on_fire_and_allows_post_restore_write() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(111, true, "Hello", FaultTrigger::OnFirstWrite);
    world.when_data_received(1, 111, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_update_binary(1, 111, 0, &[0x00, 0x01, 0xAA]);
    world.then_deactivate_notification_matches(111, 1, rf::DeactivateReason::RfLinkLoss);
    assert_eq!(world.tag.fault_trigger(), FaultTrigger::None);

    world.tag.apply_update(&T4atUpdate { visible: Some(true), ..Default::default() }).unwrap();
    world.when_activated(1, 111);
    world.when_data_received(1, 111, &CMD_SELECT_NDEF);
    world.then_data_matches(&SW_OK);
    world.when_update_binary(1, 111, 0, &[0x00, 0x01, 0xAA]);
    world.then_data_matches(&SW_OK);
    assert_eq!(world.tag.live_ndef_bytes(), &[0xAA]);
}

#[test]
fn session_deactivation_resets_apdu_count_for_subsequent_session() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(107, true, "Hello", FaultTrigger::AfterNApdus(2));
    world.when_data_received(1, 107, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 107, &CMD_READ_CC_ALL);
    world.then_data_ends_with(&SW_OK);

    world.when_deactivate_received(1, 107);

    world.when_activated(1, 107);
    world.when_data_received(1, 107, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 107, &CMD_READ_CC_ALL);
    world.then_data_ends_with(&SW_OK);
    world.when_data_received(1, 107, &CMD_SELECT_NDEF);
    world.then_deactivate_notification_matches(107, 1, rf::DeactivateReason::RfLinkLoss);
}

#[test]
fn apply_update_fault_trigger_resets_apdu_count_mid_session() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(108, true, "Hello", FaultTrigger::AfterNApdus(2));
    world.when_data_received(1, 108, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 108, &CMD_READ_CC_ALL);
    world.then_data_ends_with(&SW_OK);

    world
        .tag
        .apply_update(&T4atUpdate {
            fault_trigger: Some(FaultTrigger::AfterNApdus(2)),
            ..Default::default()
        })
        .unwrap();

    world.when_data_received(1, 108, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 108, &CMD_READ_CC_ALL);
    world.then_data_ends_with(&SW_OK);
    world.when_data_received(1, 108, &CMD_SELECT_NDEF);
    world.then_deactivate_notification_matches(108, 1, rf::DeactivateReason::RfLinkLoss);
}

#[test]
fn apply_update_unformat_mid_session_does_not_restart_after_n_apdus() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(116, true, "Hello", FaultTrigger::AfterNApdus(2));
    world.when_data_received(1, 116, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);

    world.tag.apply_update(&T4atUpdate { formatted: Some(false), ..Default::default() }).unwrap();

    world.when_data_received(1, 116, &CMD_SELECT_CC);
    world.then_data_matches(&SW_FILE_NOT_FOUND);
    world.when_data_received(1, 116, &CMD_SELECT_CC);
    world.then_deactivate_notification_matches(116, 1, rf::DeactivateReason::RfLinkLoss);
}

#[test]
fn apply_update_idempotent_visible_mid_session_does_not_restart_after_n_apdus() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(117, true, "Hello", FaultTrigger::AfterNApdus(2));
    world.when_data_received(1, 117, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);

    world.tag.apply_update(&T4atUpdate { visible: Some(true), ..Default::default() }).unwrap();

    world.when_data_received(1, 117, &CMD_SELECT_CC);
    world.then_data_matches(&SW_OK);
    world.when_data_received(1, 117, &CMD_SELECT_CC);
    world.then_deactivate_notification_matches(117, 1, rf::DeactivateReason::RfLinkLoss);
}

#[test]
fn empty_data_frame_does_not_advance_apdu_count_or_trigger_fault_when_armed() {
    let mut world =
        T4atWorld::given_tag_with_fault_trigger(126, true, "Hello", FaultTrigger::AfterNApdus(1));
    world.when_data_received(1, 126, &[]);
    world.then_data_matches(&[]);
    world.then_active_reader_is(Some(1));

    world.when_data_received(1, 126, &CMD_SELECT_AID_V2);
    world.then_data_matches(&SW_OK);

    world.when_data_received(1, 126, &CMD_SELECT_CC);
    world.then_deactivate_notification_matches(126, 1, rf::DeactivateReason::RfLinkLoss);
}
