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

use crate::t4at::desfire::{
    CLA_DESFIRE, DESFIRE_FILE_CC_EV1, DESFIRE_FILE_NDEF_EV1, DESFIRE_INS_ADDITIONAL_FRAME,
    DESFIRE_INS_CREATE_APPLICATION, DESFIRE_INS_CREATE_DATA_FILE, DESFIRE_INS_GET_VERSION,
    DESFIRE_INS_SELECT_APP, DESFIRE_INS_WRITE_DATA, DESFIRE_SW_APPLICATION_NOT_FOUND,
    DESFIRE_SW_BOUNDARY_ERROR, DESFIRE_SW_DUPLICATE_ERROR, DESFIRE_SW_FILE_NOT_FOUND,
    DESFIRE_SW_ILLEGAL_COMMAND_CODE, DESFIRE_SW_LENGTH_ERROR, DESFIRE_SW_OK,
    DESFIRE_SW_PARAMETER_ERROR, DESFIRE_SW_PERMISSION_DENIED, DESFIRE_WRITE_DATA_HEADER_LEN,
};

use super::*;

mod desfire_discovery_tests;
mod desfire_tests;
mod fault_tests;
mod read_tests;
mod session_tests;
mod write_tests;

const DEFAULT_UID_7B: [u8; 7] = [0x04, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06];

const CMD_SELECT_AID_V2: [u8; 13] =
    [0x00, 0xA4, 0x04, 0x00, 0x07, 0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x01, 0x00];
const CMD_SELECT_AID_V1: [u8; 12] =
    [0x00, 0xA4, 0x04, 0x00, 0x07, 0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x00];
const CMD_SELECT_CC: [u8; 7] = [0x00, 0xA4, 0x00, 0x00, 0x02, 0xE1, 0x03];
const CMD_SELECT_CC_NO_FCI: [u8; 7] = [0x00, 0xA4, 0x00, 0x0C, 0x02, 0xE1, 0x03];
const CMD_SELECT_NDEF: [u8; 7] = [0x00, 0xA4, 0x00, 0x00, 0x02, 0xE1, 0x04];
const CMD_READ_CC_ALL: [u8; 5] = [0x00, 0xB0, 0x00, 0x00, 0x0F];
const CMD_READ_NLEN: [u8; 5] = [0x00, 0xB0, 0x00, 0x00, 0x02];

const CMD_DESFIRE_GET_VERSION: [u8; 5] = [CLA_DESFIRE, DESFIRE_INS_GET_VERSION, 0x00, 0x00, 0x00];
const CMD_DESFIRE_ADDITIONAL_FRAME: [u8; 5] =
    [CLA_DESFIRE, DESFIRE_INS_ADDITIONAL_FRAME, 0x00, 0x00, 0x00];
const CMD_DESFIRE_SELECT_PICC_APP: [u8; 8] =
    [CLA_DESFIRE, DESFIRE_INS_SELECT_APP, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00];
const CMD_DESFIRE_SELECT_APP: [u8; 9] =
    [CLA_DESFIRE, DESFIRE_INS_SELECT_APP, 0x00, 0x00, 0x03, 0x01, 0x00, 0x00, 0x00];
const CMD_DESFIRE_CREATE_APPLICATION: [u8; 20] = [
    0x90, 0xCA, 0x00, 0x00, 0x0E, 0x01, 0x00, 0x00, 0x0F, 0x21, 0x05, 0xE1, 0xD2, 0x76, 0x00, 0x00,
    0x85, 0x01, 0x01, 0x00,
];
const CMD_DESFIRE_CREATE_CC_FILE: [u8; 15] =
    [0x90, 0xCD, 0x00, 0x00, 0x09, 0x01, 0x03, 0xE1, 0x00, 0xEE, 0xEE, 0x0F, 0x00, 0x00, 0x00];
const CMD_DESFIRE_CREATE_NDEF_FILE: [u8; 15] =
    [0x90, 0xCD, 0x00, 0x00, 0x09, 0x02, 0x04, 0xE1, 0x00, 0xEE, 0xEE, 0x00, 0x10, 0x00, 0x00];

const NDEF_FILE_EMPTY_NLEN: [u8; 2] = [0x00, 0x00];
const RESP_DESFIRE_HARDWARE_VERSION: [u8; 9] =
    [0x04, 0x01, 0x01, 0x01, 0x00, 0x18, 0x05, 0x91, 0xAF];
const RESP_DESFIRE_SOFTWARE_VERSION: [u8; 9] =
    [0x04, 0x01, 0x01, 0x01, 0x04, 0x18, 0x05, 0x91, 0xAF];
const RESP_DESFIRE_UID_FRAME: [u8; 16] = [
    0x04, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x91, 0x00,
];

fn ndef_text(text: &str) -> Vec<u8> {
    if text.is_empty() {
        return Vec::new();
    }
    let lang = b"en";
    let payload_len = u8::try_from(1 + lang.len() + text.len()).unwrap();
    let status = u8::try_from(lang.len()).unwrap();
    [&[0xD1, 0x01, payload_len, 0x54, status][..], lang, text.as_bytes()].concat()
}

fn base_config<'a>(rf_id: u16, uid: &'a [u8], ndef_message: &'a [u8]) -> T4atConfig<'a> {
    T4atConfig {
        rf_id,
        uid,
        ndef_message,
        visible: true,
        read_only: false,
        formatted: true,
        fault_trigger: FaultTrigger::None,
    }
}

struct T4atWorld {
    tag: T4atTag,
    last_action: Option<rf::RfPacket>,
}

impl T4atWorld {
    fn from_config(config: &T4atConfig<'_>) -> Self {
        Self { tag: T4atTag::try_new(config).unwrap(), last_action: None }
    }

    fn given_formatted_tag(rf_id: u16, uid: &[u8], ndef_str: &str) -> Self {
        let ndef = ndef_text(ndef_str);
        Self::from_config(&base_config(rf_id, uid, &ndef))
    }

    fn given_read_only_tag(rf_id: u16, uid: &[u8], ndef_str: &str) -> Self {
        let ndef = ndef_text(ndef_str);
        let mut cfg = base_config(rf_id, uid, &ndef);
        cfg.read_only = true;
        Self::from_config(&cfg)
    }

    fn given_unformatted_tag(rf_id: u16, uid: &[u8]) -> Self {
        let mut cfg = base_config(rf_id, uid, &[]);
        cfg.formatted = false;
        Self::from_config(&cfg)
    }

    fn given_invisible_tag(rf_id: u16, uid: &[u8]) -> Self {
        let ndef = ndef_text("Hello");
        let mut cfg = base_config(rf_id, uid, &ndef);
        cfg.visible = false;
        Self::from_config(&cfg)
    }

    fn given_activated_tag(rf_id: u16, uid: &[u8], ndef_str: &str) -> Self {
        let mut world = Self::given_formatted_tag(rf_id, uid, ndef_str);
        world.when_activated(1, rf_id);
        world.last_action = None;
        world
    }

    fn given_tag_with_fault_trigger(
        rf_id: u16,
        formatted: bool,
        ndef_str: &str,
        fault_trigger: FaultTrigger,
    ) -> Self {
        let ndef = ndef_text(ndef_str);
        let cfg = T4atConfig {
            rf_id,
            uid: &DEFAULT_UID_7B,
            ndef_message: &ndef,
            visible: true,
            read_only: false,
            formatted,
            fault_trigger,
        };
        let mut world = Self::from_config(&cfg);
        world.when_activated(1, rf_id);
        world.last_action = None;
        world
    }

    fn given_activated_unformatted_tag(rf_id: u16, uid: &[u8]) -> Self {
        let mut world = Self::given_unformatted_tag(rf_id, uid);
        world.when_activated(1, rf_id);
        world.last_action = None;
        world
    }

    fn when_poll_received(&mut self, sender: u16, technology: rf::Technology) {
        let pkt: rf::RfPacket = rf::PollCommand {
            sender,
            receiver: u16::MAX,
            technology,
            protocol: rf::Protocol::Undetermined,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: RF_POWER_LEVEL_NOMINAL,
            format: rf::PollingFrameFormat::Short,
            payload: vec![],
        }
        .try_into()
        .unwrap();
        self.last_action = self.tag.handle_packet(&pkt);
    }

    fn when_rats_received(&mut self, sender: u16, receiver: u16) {
        let pkt: rf::RfPacket = rf::IsoDepT4ATSelectCommand {
            sender,
            receiver,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: RF_POWER_LEVEL_NOMINAL,
            param: 0x80,
        }
        .try_into()
        .unwrap();
        self.last_action = self.tag.handle_packet(&pkt);
    }

    fn when_data_received(&mut self, sender: u16, receiver: u16, data: &[u8]) {
        let pkt: rf::RfPacket = rf::Data {
            sender,
            receiver,
            technology: rf::Technology::NfcA,
            protocol: rf::Protocol::IsoDep,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: RF_POWER_LEVEL_NOMINAL,
            data: data.to_vec(),
        }
        .try_into()
        .unwrap();
        self.last_action = self.tag.handle_packet(&pkt);
    }

    fn when_deactivate_received(&mut self, sender: u16, receiver: u16) {
        let pkt: rf::RfPacket = rf::DeactivateNotification {
            sender,
            receiver,
            technology: rf::Technology::NfcA,
            protocol: rf::Protocol::IsoDep,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: RF_POWER_LEVEL_NOMINAL,
            type_: rf::DeactivateType::Discovery,
            reason: rf::DeactivateReason::EndpointRequest,
        }
        .try_into()
        .unwrap();
        self.last_action = self.tag.handle_packet(&pkt);
    }

    fn when_activated(&mut self, sender: u16, receiver: u16) {
        self.when_poll_received(sender, rf::Technology::NfcA);
        self.when_rats_received(sender, receiver);
    }

    fn when_update_binary(&mut self, sender: u16, receiver: u16, offset: u16, data: &[u8]) {
        let [p1, p2] = offset.to_be_bytes();
        let lc = u8::try_from(data.len()).unwrap();
        let apdu = [&[CLA_STANDARD, INS_UPDATE_BINARY, p1, p2, lc][..], data].concat();
        self.when_data_received(sender, receiver, &apdu);
    }

    fn when_desfire_write_data(
        &mut self,
        sender: u16,
        receiver: u16,
        file_no: u8,
        offset: usize,
        data: &[u8],
    ) {
        let [off0, off1, off2, _] = u32::try_from(offset).unwrap().to_le_bytes();
        let data_len = u8::try_from(data.len()).unwrap();
        let lc =
            data_len.checked_add(u8::try_from(DESFIRE_WRITE_DATA_HEADER_LEN).unwrap()).unwrap();
        let apdu = [
            &[CLA_DESFIRE, DESFIRE_INS_WRITE_DATA, 0x00, 0x00, lc, file_no][..],
            &[off0, off1, off2, data_len, 0x00, 0x00],
            data,
            &[0x00],
        ]
        .concat();
        self.when_data_received(sender, receiver, &apdu);
    }

    fn expect_desfire_application_and_files_created(&mut self, sender: u16, receiver: u16) {
        self.when_data_received(sender, receiver, &CMD_DESFIRE_CREATE_APPLICATION);
        self.then_data_matches(&DESFIRE_SW_OK);
        self.when_data_received(sender, receiver, &CMD_DESFIRE_SELECT_APP);
        self.then_data_matches(&DESFIRE_SW_OK);
        self.when_data_received(sender, receiver, &CMD_DESFIRE_CREATE_CC_FILE);
        self.then_data_matches(&DESFIRE_SW_OK);
        self.when_data_received(sender, receiver, &CMD_DESFIRE_CREATE_NDEF_FILE);
        self.then_data_matches(&DESFIRE_SW_OK);
    }

    fn expect_desfire_cc_written(&mut self, sender: u16, receiver: u16, read_only: bool) {
        self.when_desfire_write_data(
            sender,
            receiver,
            DESFIRE_FILE_CC_EV1,
            0,
            &T4atTag::build_cc_file(read_only),
        );
        self.then_data_matches(&DESFIRE_SW_OK);
    }

    fn then_poll_response_matches(
        &self,
        expected_sender: u16,
        expected_receiver: u16,
        expected_bit_frame_sdd: u8,
        expected_nfcid1: &[u8],
    ) {
        let pkt = self.last_action.as_ref().unwrap();
        match pkt.specialize().unwrap() {
            rf::RfPacketChild::NfcAPollResponse(resp) => {
                assert_eq!(resp.sender(), expected_sender);
                assert_eq!(resp.receiver(), expected_receiver);
                assert_eq!(resp.protocol(), rf::Protocol::IsoDep);
                assert_eq!(resp.int_protocol(), INT_PROTOCOL_ISO_DEP);
                assert_eq!(resp.platform_config(), PLATFORM_CONFIG_DESFIRE);
                assert_eq!(resp.bit_frame_sdd(), expected_bit_frame_sdd);
                assert_eq!(resp.nfcid1(), expected_nfcid1);
            }
            other => panic!("expected NfcAPollResponse, got {other:?}"),
        }
    }

    fn then_ats_response_matches(
        &self,
        expected_sender: u16,
        expected_receiver: u16,
        expected_ats: &[u8],
    ) {
        let pkt = self.last_action.as_ref().unwrap();
        match pkt.specialize().unwrap() {
            rf::RfPacketChild::IsoDepT4ATSelectResponse(resp) => {
                assert_eq!(resp.sender(), expected_sender);
                assert_eq!(resp.receiver(), expected_receiver);
                assert_eq!(resp.rats_response(), expected_ats);
            }
            other => panic!("expected IsoDepT4ATSelectResponse, got {other:?}"),
        }
    }

    fn then_deactivate_notification_matches(
        &self,
        expected_sender: u16,
        expected_receiver: u16,
        expected_reason: rf::DeactivateReason,
    ) {
        let pkt = self.last_action.as_ref().unwrap();
        match pkt.specialize().unwrap() {
            rf::RfPacketChild::DeactivateNotification(cmd) => {
                assert_eq!(cmd.sender(), expected_sender);
                assert_eq!(cmd.receiver(), expected_receiver);
                assert_eq!(cmd.type_(), rf::DeactivateType::Discovery);
                assert_eq!(cmd.reason(), expected_reason);
            }
            other => panic!("expected DeactivateNotification, got {other:?}"),
        }
    }

    fn then_action_is_none(&self) {
        assert_eq!(self.last_action, None);
    }

    fn last_data(&self) -> Vec<u8> {
        let pkt = self.last_action.as_ref().unwrap();
        match pkt.specialize().unwrap() {
            rf::RfPacketChild::Data(data) => data.data().clone(),
            other => panic!("expected rf::Data, got {other:?}"),
        }
    }

    fn then_data_matches(&self, expected: &[u8]) {
        assert_eq!(self.last_data(), expected);
    }

    fn then_data_length_is(&self, expected_len: usize) {
        assert_eq!(self.last_data().len(), expected_len);
    }

    fn then_data_ends_with(&self, expected_suffix: &[u8]) {
        let actual = self.last_data();
        assert!(
            actual.ends_with(expected_suffix),
            "expected data to end with {expected_suffix:?}, got {actual:?}",
        );
    }

    fn then_active_reader_is(&self, expected: Option<u16>) {
        assert_eq!(self.tag.active_reader(), expected);
    }
}
