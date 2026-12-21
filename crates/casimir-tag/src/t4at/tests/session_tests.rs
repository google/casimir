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
fn poll_and_rats_activation_on_7_byte_uid_returns_iso_dep_and_desfire_ats() {
    let mut world = T4atWorld::given_formatted_tag(100, &DEFAULT_UID_7B, "Hello");
    world.when_poll_received(1, rf::Technology::NfcA);
    world.then_poll_response_matches(100, 1, BIT_FRAME_SDD_B3, &DEFAULT_UID_7B);
    world.when_rats_received(1, 100);
    world.then_ats_response_matches(100, 1, &DESFIRE_ATS_RESPONSE);
}

#[test]
fn poll_on_4_byte_uid_reports_bit_frame_sdd_b4_0x08() {
    let uid = [0x01, 0x02, 0x03, 0x04];
    let mut world = T4atWorld::given_formatted_tag(101, &uid, "Hello");
    world.when_poll_received(1, rf::Technology::NfcA);
    world.then_poll_response_matches(101, 1, BIT_FRAME_SDD_B4, &uid);
}

#[test]
fn poll_on_10_byte_uid_reports_bit_frame_sdd_b3_0x04() {
    let uid = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A];
    let mut world = T4atWorld::given_formatted_tag(102, &uid, "Hello");
    world.when_poll_received(1, rf::Technology::NfcA);
    world.then_poll_response_matches(102, 1, BIT_FRAME_SDD_B3, &uid);
}

#[test]
fn non_nfca_poll_command_is_ignored() {
    let mut world = T4atWorld::given_formatted_tag(103, &DEFAULT_UID_7B, "Hello");
    world.when_poll_received(2, rf::Technology::NfcB);
    world.then_action_is_none();
}

#[test]
fn invisible_tag_ignores_poll_command() {
    let mut world = T4atWorld::given_invisible_tag(104, &DEFAULT_UID_7B);
    world.when_poll_received(1, rf::Technology::NfcA);
    world.then_action_is_none();
}

#[test]
fn packet_from_own_rf_id_is_ignored() {
    let mut world = T4atWorld::given_formatted_tag(55, &DEFAULT_UID_7B, "SelfEcho");
    world.when_poll_received(55, rf::Technology::NfcA);
    world.then_action_is_none();
}

#[test]
fn unicast_packet_for_other_rf_id_is_ignored() {
    let mut world = T4atWorld::given_formatted_tag(56, &DEFAULT_UID_7B, "Unicast");
    world.when_rats_received(1, 99);
    world.then_action_is_none();
}

#[test]
fn broadcast_rats_select_command_is_ignored() {
    let mut world = T4atWorld::given_formatted_tag(57, &DEFAULT_UID_7B, "BroadcastRats");
    world.when_rats_received(1, u16::MAX);
    world.then_action_is_none();
    world.then_active_reader_is(None);
}

#[test]
fn broadcast_deactivate_notification_is_ignored() {
    let mut world = T4atWorld::given_activated_tag(58, &DEFAULT_UID_7B, "BroadcastDeact");
    world.when_deactivate_received(1, u16::MAX);
    world.then_action_is_none();
    world.then_active_reader_is(Some(1));
}

#[test]
fn set_rf_id_updates_sender_in_subsequent_poll_responses() {
    let mut world = T4atWorld::given_formatted_tag(10, &DEFAULT_UID_7B, "Rebind");
    world.tag.set_rf_id(77);
    assert_eq!(world.tag.rf_id(), 77);
    world.when_poll_received(1, rf::Technology::NfcA);
    world.then_poll_response_matches(77, 1, BIT_FRAME_SDD_B3, &DEFAULT_UID_7B);
}

#[test]
fn active_reader_arbitration_ignores_competing_reader_until_deactivation() {
    let mut world = T4atWorld::given_formatted_tag(50, &DEFAULT_UID_7B, "Arbitration");
    world.when_activated(1, 50);
    world.then_active_reader_is(Some(1));

    world.when_poll_received(2, rf::Technology::NfcA);
    world.then_action_is_none();
    world.when_rats_received(2, 50);
    world.then_action_is_none();
    world.when_data_received(2, 50, &[0x00, 0xA4, 0x04, 0x00]);
    world.then_action_is_none();
    world.when_deactivate_received(2, 50);
    world.then_action_is_none();
    world.then_active_reader_is(Some(1));

    world.when_deactivate_received(1, 50);
    world.then_active_reader_is(None);

    world.when_activated(2, 50);
    world.then_active_reader_is(Some(2));
}

#[test]
fn repoll_from_active_reader_clears_session_state_and_responds() {
    let mut world = T4atWorld::given_activated_tag(59, &DEFAULT_UID_7B, "Repoll");
    world.when_data_received(1, 59, &CMD_DESFIRE_SELECT_APP);
    world.then_data_matches(&DESFIRE_SW_OK);

    world.when_poll_received(1, rf::Technology::NfcA);
    world.then_poll_response_matches(59, 1, BIT_FRAME_SDD_B3, &DEFAULT_UID_7B);
    world.then_active_reader_is(None);

    world.when_data_received(1, 59, &CMD_SELECT_AID_V2);
    world.then_action_is_none();
}

#[test]
fn data_with_non_nfca_tech_or_non_isodep_protocol_is_ignored() {
    let mut world = T4atWorld::given_activated_tag(60, &DEFAULT_UID_7B, "FilterData");
    let rx_before = world.tag.rx_count();
    let tx_before = world.tag.tx_count();

    let non_nfca: rf::RfPacket = rf::Data {
        sender: 1,
        receiver: 60,
        technology: rf::Technology::NfcB,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: RF_POWER_LEVEL_NOMINAL,
        data: CMD_SELECT_AID_V2.to_vec(),
    }
    .try_into()
    .unwrap();
    assert!(world.tag.handle_packet(&non_nfca).is_none());

    let non_isodep: rf::RfPacket = rf::Data {
        sender: 1,
        receiver: 60,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::T2t,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: RF_POWER_LEVEL_NOMINAL,
        data: CMD_SELECT_AID_V2.to_vec(),
    }
    .try_into()
    .unwrap();
    assert!(world.tag.handle_packet(&non_isodep).is_none());
    assert_eq!(world.tag.rx_count(), rx_before);
    assert_eq!(world.tag.tx_count(), tx_before);
}

#[test]
fn frame_counters_increment_across_poll_select_data_and_deactivate() {
    let mut world = T4atWorld::given_formatted_tag(61, &DEFAULT_UID_7B, "Counters");
    assert_eq!((world.tag.rx_count(), world.tag.tx_count()), (0, 0));

    world.when_poll_received(1, rf::Technology::NfcA);
    assert_eq!((world.tag.rx_count(), world.tag.tx_count()), (1, 1));
    world.when_rats_received(1, 61);
    assert_eq!((world.tag.rx_count(), world.tag.tx_count()), (2, 2));
    world.when_data_received(1, 61, &CMD_SELECT_AID_V2);
    assert_eq!((world.tag.rx_count(), world.tag.tx_count()), (3, 3));
    world.when_deactivate_received(1, 61);
    assert_eq!((world.tag.rx_count(), world.tag.tx_count()), (4, 3));
}

#[test]
fn active_reader_with_seq_increments_across_activations() {
    let mut world = T4atWorld::given_formatted_tag(52, &DEFAULT_UID_7B, "Seq");
    world.when_rats_received(1, 52);
    assert_eq!(world.tag.active_reader_with_seq(), Some((1, 1)));
    world.when_deactivate_received(1, 52);
    world.when_rats_received(2, 52);
    assert_eq!(world.tag.active_reader_with_seq(), Some((2, 2)));
}

#[test]
fn release_active_reader_clears_matching_reader_without_transmitting() {
    let mut world = T4atWorld::given_activated_tag(53, &DEFAULT_UID_7B, "Release");
    let tx_before = world.tag.tx_count();
    world.tag.release_active_reader(1);
    assert_eq!(world.tag.active_reader(), None);
    assert_eq!(world.tag.tx_count(), tx_before);
}

#[test]
fn release_active_reader_ignores_non_matching_reader_id() {
    let mut world = T4atWorld::given_activated_tag(54, &DEFAULT_UID_7B, "Keep");
    world.tag.release_active_reader(99);
    assert_eq!(world.tag.active_reader(), Some(1));
}

#[test]
fn deactivate_active_reader_emits_discovery_deactivate_notification() {
    let mut world = T4atWorld::given_activated_tag(50, &DEFAULT_UID_7B, "LinkLoss");
    world.last_action = world.tag.deactivate_active_reader(rf::DeactivateReason::RfLinkLoss);
    world.then_active_reader_is(None);
    world.then_deactivate_notification_matches(50, 1, rf::DeactivateReason::RfLinkLoss);
}

#[test]
fn try_new_rejects_invalid_uid_length() {
    let err = T4atTag::try_new(&base_config(10, &[0x04, 0x01, 0x02], &[])).unwrap_err();
    assert_eq!(err, T4atError::InvalidUidLength { len_bytes: 3 });
}

#[test]
fn try_new_rejects_4_byte_uid_with_cascade_tag_0x88_in_uid0() {
    let err = T4atTag::try_new(&base_config(10, &[0x88, 0x01, 0x02, 0x03], &[])).unwrap_err();
    assert_eq!(err, T4atError::InvalidUidCascadeByte);
}

#[test]
fn try_new_rejects_7_byte_uid_with_cascade_tag_0x88_in_uid3() {
    let err = T4atTag::try_new(&base_config(10, &[0x04, 0x01, 0x02, 0x88, 0x04, 0x05, 0x06], &[]))
        .unwrap_err();
    assert_eq!(err, T4atError::InvalidUidCascadeByte);
}

#[test]
fn try_new_accepts_7_byte_uid_with_0x88_in_uid0_when_uid3_differs() {
    let uid = [0x88, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
    let tag = T4atTag::try_new(&base_config(10, &uid, &[])).unwrap();
    assert_eq!(tag.uid_bytes(), &uid);
}

#[test]
fn try_new_with_oversized_ndef_returns_ndef_too_large_error() {
    let oversized = [0xA5u8; MAX_T4AT_NDEF_MESSAGE_BYTES + 1];
    let err = T4atTag::try_new(&base_config(100, &DEFAULT_UID_7B, &oversized)).unwrap_err();
    assert_eq!(
        err,
        T4atError::NdefTooLarge {
            len_bytes: MAX_T4AT_NDEF_MESSAGE_BYTES + 1,
            max_bytes: MAX_T4AT_NDEF_MESSAGE_BYTES,
        }
    );
}

#[test]
fn try_new_with_exact_capacity_4094_bytes_succeeds() {
    let exact_payload = [0x5Au8; MAX_T4AT_NDEF_MESSAGE_BYTES];
    let tag = T4atTag::try_new(&base_config(101, &DEFAULT_UID_7B, &exact_payload)).unwrap();
    assert_eq!(tag.live_ndef_bytes(), exact_payload.as_slice());
}

#[test]
fn try_new_with_empty_ndef_formatted_succeeds() {
    let tag = T4atTag::try_new(&base_config(104, &DEFAULT_UID_7B, &[])).unwrap();
    assert!(tag.is_formatted());
    assert_eq!(tag.live_ndef_bytes(), []);
}

#[test]
fn unformatted_tag_initializes_with_empty_ndef() {
    let world = T4atWorld::given_unformatted_tag(20, &DEFAULT_UID_7B);
    assert!(!world.tag.is_formatted());
    assert_eq!(world.tag.live_ndef_bytes(), []);
}

#[test]
fn t4at_error_display_formats_uid_and_ndef_bounds() {
    assert!(T4atError::InvalidUidLength { len_bytes: 5 }.to_string().contains("5 bytes"));
    assert!(T4atError::InvalidUidCascadeByte.to_string().contains("0x88"));
    assert!(
        T4atError::NdefTooLarge { len_bytes: 5000, max_bytes: 4094 }.to_string().contains("4094")
    );
}
