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

//! Sans-I/O NFC Forum Type 4A / MIFARE DESFire tag state machine.

use std::fmt;

use casimir::packets::rf;
use log::debug;

use crate::apdu::{ParsedApdu, SW_WRONG_LENGTH, parse_apdu};
mod desfire;

use desfire::{
    CLA_DESFIRE, DESFIRE_INS_CREATE_DATA_FILE, DESFIRE_SW_BOUNDARY_ERROR,
    DESFIRE_SW_DUPLICATE_ERROR, DESFIRE_SW_LENGTH_ERROR, DESFIRE_SW_PERMISSION_DENIED, DesfireApp,
    DesfireFormatProgress, DesfireStep, is_desfire_write_ins,
};

const CC_FILE_LEN_U16: u16 = 15;
const CC_FILE_LEN: usize = CC_FILE_LEN_U16 as usize;
const CC_WRITE_ACCESS_OFFSET: usize = CC_FILE_LEN - 1;
const CC_FULL_MASK: u16 = (1 << CC_FILE_LEN) - 1;

const MAX_T4AT_NDEF_FILE_CAPACITY_U16: u16 = 4096;
/// Maximum Type 4A NDEF Elementary File (`0xE104`) capacity in bytes (including 2-byte `NLEN`).
pub const MAX_T4AT_NDEF_FILE_CAPACITY: usize = MAX_T4AT_NDEF_FILE_CAPACITY_U16 as usize;

const NLEN_HEADER_BYTES: usize = 2;
const NLEN_HEADER_FULL_MASK: u8 = (1 << NLEN_HEADER_BYTES) - 1;

/// Maximum raw NDEF message size in bytes for Type 4A tags (excluding the 2-byte `NLEN` header).
pub const MAX_T4AT_NDEF_MESSAGE_BYTES: usize = MAX_T4AT_NDEF_FILE_CAPACITY - NLEN_HEADER_BYTES;

const UID_SINGLE_LEN: usize = 4;
const UID_CASCADE_TAG: u8 = 0x88;

const SW_OK: [u8; 2] = [0x90, 0x00];
const SW_CONDITIONS_NOT_SATISFIED: [u8; 2] = [0x69, 0x85];
const SW_FILE_NOT_FOUND: [u8; 2] = [0x6A, 0x82];
const SW_INCORRECT_P1P2: [u8; 2] = [0x6A, 0x86];
const SW_WRONG_P1P2: [u8; 2] = [0x6B, 0x00];
const SW_INS_NOT_SUPPORTED: [u8; 2] = [0x6D, 0x00];
const SW_CLA_NOT_SUPPORTED: [u8; 2] = [0x6E, 0x00];

// Casimir's `IsoDepT4ATSelectResponse.rats_response` excludes the leading ISO/IEC 14443-4 `TL`
// length byte because `casimir::controller` prepends `TL` when building the NCI activation payload.
const DESFIRE_ATS_RESPONSE: [u8; 5] = [0x75, 0x77, 0x81, 0x02, 0x80];

const RF_POWER_LEVEL_NOMINAL: u8 = 10;
// Cf [DIGITAL] Table 10: SENS_RES[0] bits b5..b1 (Bit Frame Anticollision; Casimir computes
// UID-size bits b8..b7 from `nfcid1.len()`). `0x04` yields `SENS_RES[0] = 0x44` for 7B DESFire tags.
const BIT_FRAME_SDD_B4: u8 = 0x08;
const BIT_FRAME_SDD_B3: u8 = 0x04;
const PLATFORM_CONFIG_DESFIRE: u8 = 0x03;
const INT_PROTOCOL_ISO_DEP: u8 = 0b01;

const CC_FILE_ID: [u8; 2] = [0xE1, 0x03];
const NDEF_FILE_ID: [u8; 2] = [0xE1, 0x04];
const T4T_V2_APP_ID: [u8; 7] = [0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x01];
const T4T_V1_APP_ID: [u8; 7] = [0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x00];

const CC_LEN_BYTES: [u8; 2] = CC_FILE_LEN_U16.to_be_bytes();
const T4T_MAX_R_APDU_DATA_BYTES: [u8; 2] = 0x00FFu16.to_be_bytes();
const T4T_MAX_C_APDU_DATA_BYTES: [u8; 2] = 0x00FFu16.to_be_bytes();
const MAX_NDEF_SIZE_BYTES: [u8; 2] = MAX_T4AT_NDEF_FILE_CAPACITY_U16.to_be_bytes();

const T4T_SPEC_VERSION_2_0: u8 = 0x20;
const T4T_NDEF_TLV_TAG: u8 = 0x04;
const T4T_NDEF_TLV_LEN: u8 = 0x06;

const CC_ACCESS_GRANTED: u8 = 0x00;
const CC_ACCESS_DISABLED: u8 = 0xFF;

const CLA_STANDARD: u8 = 0x00;
const INS_SELECT: u8 = 0xA4;
const INS_READ_BINARY: u8 = 0xB0;
const INS_UPDATE_BINARY: u8 = 0xD6;

const P1_SELECT_BY_DF_NAME: u8 = 0x04;
const P1_SELECT_BY_EF_ID: u8 = 0x00;
const P2_SELECT_FIRST_OR_ONLY: u8 = 0x00;
const P2_SELECT_NO_FCI: u8 = 0x0C;

const EF_FILE_ID_LEN: usize = 2;
const DEFAULT_READ_BINARY_LE: usize = 256;

/// One-shot RF link-loss trigger condition evaluated before APDU execution.
///
/// Firing disarms the trigger back to [`FaultTrigger::None`], sets `visible = false`, and emits
/// a [`rf::DeactivateReason::RfLinkLoss`] deactivation notification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FaultTrigger {
    #[default]
    None,
    OnNextApdu,
    OnFirstWrite,
    /// Fires before APDU execution once `apdu_count > n`, so `AfterNApdus(0)` fires on the
    /// first APDU (equivalent to [`FaultTrigger::OnNextApdu`]).
    AfterNApdus(u32),
}

/// Validation errors returned when constructing or updating a [`T4atTag`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum T4atError {
    InvalidUidLength { len_bytes: usize },
    InvalidUidCascadeByte,
    NdefTooLarge { len_bytes: usize, max_bytes: usize },
}

impl fmt::Display for T4atError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidUidLength { len_bytes } => write!(
                f,
                "invalid ISO 14443-3A UID length: got {len_bytes} bytes, expected 4, 7, or 10 bytes"
            ),
            Self::InvalidUidCascadeByte => f.write_str(
                "invalid ISO 14443-3A UID: cascade tag 0x88 is forbidden in UID[0] (4-byte) or UID[3] (7-byte)",
            ),
            Self::NdefTooLarge { len_bytes, max_bytes } => write!(
                f,
                "NDEF message length ({len_bytes} bytes) exceeds maximum capacity ({max_bytes} bytes)"
            ),
        }
    }
}

impl std::error::Error for T4atError {}

/// Initialization parameters for [`T4atTag::try_new`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct T4atConfig<'a> {
    pub rf_id: u16,
    pub uid: &'a [u8],
    pub ndef_message: &'a [u8],
    pub visible: bool,
    pub read_only: bool,
    pub formatted: bool,
    pub fault_trigger: FaultTrigger,
}

/// Partial state update parameters for [`T4atTag::apply_update`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct T4atUpdate<'a> {
    pub ndef_message: Option<&'a [u8]>,
    pub visible: Option<bool>,
    pub read_only: Option<bool>,
    pub formatted: Option<bool>,
    pub fault_trigger: Option<FaultTrigger>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectedFile {
    None,
    App,
    Cc,
    Ndef,
}

fn with_sw(payload: &[u8], sw: [u8; 2]) -> Vec<u8> {
    [payload, &sw[..]].concat()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileWriteError {
    OffsetOutOfBounds,
    LengthOutOfBounds,
    PermissionDenied,
}

impl FileWriteError {
    fn to_iso_sw(self) -> [u8; 2] {
        match self {
            Self::OffsetOutOfBounds => SW_WRONG_P1P2,
            Self::LengthOutOfBounds => SW_WRONG_LENGTH,
            Self::PermissionDenied => SW_CONDITIONS_NOT_SATISFIED,
        }
    }

    fn to_desfire_sw(self) -> [u8; 2] {
        match self {
            Self::OffsetOutOfBounds | Self::LengthOutOfBounds => DESFIRE_SW_BOUNDARY_ERROR,
            Self::PermissionDenied => DESFIRE_SW_PERMISSION_DENIED,
        }
    }
}

fn write_bounded_slice(buf: &mut [u8], offset: usize, data: &[u8]) -> Result<(), FileWriteError> {
    if offset >= buf.len() {
        return Err(FileWriteError::OffsetOutOfBounds);
    }
    let end = offset.saturating_add(data.len());
    let Some(dst) = buf.get_mut(offset..end) else {
        return Err(FileWriteError::LengthOutOfBounds);
    };
    dst.copy_from_slice(data);
    Ok(())
}

fn is_write_apdu(apdu: &ParsedApdu<'_>) -> bool {
    (apdu.cla == CLA_STANDARD && apdu.ins == INS_UPDATE_BINARY)
        || (apdu.cla == CLA_DESFIRE && is_desfire_write_ins(apdu.ins))
}

fn validate_uid(uid: &[u8]) -> Result<(), T4atError> {
    match uid {
        [b0, _, _, _] if *b0 == UID_CASCADE_TAG => Err(T4atError::InvalidUidCascadeByte),
        [_, _, _, b3, _, _, _] if *b3 == UID_CASCADE_TAG => Err(T4atError::InvalidUidCascadeByte),
        [_, _, _, _] | [_, _, _, _, _, _, _] | [_, _, _, _, _, _, _, _, _, _] => Ok(()),
        _ => Err(T4atError::InvalidUidLength { len_bytes: uid.len() }),
    }
}

/// Sans-I/O state machine emulating an NFC Forum Type 4A / DESFire tag.
#[derive(Debug)]
pub struct T4atTag {
    rf_id: u16,
    uid: Vec<u8>,
    visible: bool,
    read_only: bool,
    formatted: bool,
    fault_trigger: FaultTrigger,
    apdu_count: u32,
    tx_count: u32,
    rx_count: u32,
    active_reader: Option<u16>,
    activation_seq: u64,
    cc_file: [u8; CC_FILE_LEN],
    e104_file: [u8; MAX_T4AT_NDEF_FILE_CAPACITY],
    ndef_file_len: usize,
    selected_file: SelectedFile,
    selected_desfire_app: DesfireApp,
    desfire_step: DesfireStep,
    format_progress: Option<DesfireFormatProgress>,
}

impl T4atTag {
    fn build_cc_file(read_only: bool) -> [u8; CC_FILE_LEN] {
        let write_access = if read_only { CC_ACCESS_DISABLED } else { CC_ACCESS_GRANTED };
        let [cc_len_hi, cc_len_lo] = CC_LEN_BYTES;
        let [max_resp_hi, max_resp_lo] = T4T_MAX_R_APDU_DATA_BYTES;
        let [max_cmd_hi, max_cmd_lo] = T4T_MAX_C_APDU_DATA_BYTES;
        let [ndef_id_hi, ndef_id_lo] = NDEF_FILE_ID;
        let [max_ndef_hi, max_ndef_lo] = MAX_NDEF_SIZE_BYTES;
        [
            cc_len_hi,
            cc_len_lo,
            T4T_SPEC_VERSION_2_0,
            max_resp_hi,
            max_resp_lo,
            max_cmd_hi,
            max_cmd_lo,
            T4T_NDEF_TLV_TAG,
            T4T_NDEF_TLV_LEN,
            ndef_id_hi,
            ndef_id_lo,
            max_ndef_hi,
            max_ndef_lo,
            CC_ACCESS_GRANTED,
            write_access,
        ]
    }

    fn nlen_bytes(&self) -> usize {
        let [hi, lo, ..] = self.e104_file;
        usize::from(u16::from_be_bytes([hi, lo]))
    }

    fn clamped_e104_end(&self) -> usize {
        self.ndef_file_len.min(NLEN_HEADER_BYTES.saturating_add(self.nlen_bytes()))
    }

    fn ndef_message_capacity(&self) -> usize {
        self.ndef_file_len.saturating_sub(NLEN_HEADER_BYTES)
    }

    fn clear_selected_file(&mut self) {
        self.selected_file = SelectedFile::None;
    }

    fn write_e104_ndef(&mut self, raw_ndef: &[u8]) -> Result<(), T4atError> {
        let max_bytes = self.ndef_message_capacity();
        if raw_ndef.len() > max_bytes {
            return Err(T4atError::NdefTooLarge { len_bytes: raw_ndef.len(), max_bytes });
        }
        let Ok(raw_len_u16) = u16::try_from(raw_ndef.len()) else {
            return Err(T4atError::NdefTooLarge { len_bytes: raw_ndef.len(), max_bytes });
        };
        self.e104_file.fill(0);
        let [nlen_hi, nlen_lo] = raw_len_u16.to_be_bytes();
        let [b0, b1, ..] = &mut self.e104_file;
        *b0 = nlen_hi;
        *b1 = nlen_lo;
        let ndef_end = NLEN_HEADER_BYTES.saturating_add(raw_ndef.len());
        if let Some(dest) = self.e104_file.get_mut(NLEN_HEADER_BYTES..ndef_end) {
            dest.copy_from_slice(raw_ndef);
        }
        Ok(())
    }

    fn clear_formatting_state(&mut self) {
        self.format_progress = None;
        if !self.formatted {
            self.ndef_file_len = MAX_T4AT_NDEF_FILE_CAPACITY;
            self.selected_desfire_app = DesfireApp::Picc;
            self.cc_file.fill(0);
            self.e104_file.fill(0);
        }
    }

    fn clear_protocol_state(&mut self) {
        self.selected_file = SelectedFile::None;
        self.selected_desfire_app = DesfireApp::Picc;
        self.desfire_step = DesfireStep::Idle;
        self.clear_formatting_state();
    }

    fn reset_session_state(&mut self) {
        self.apdu_count = 0;
        self.clear_protocol_state();
    }

    /// Commits DESFire EV1 NDEF formatting once all Capability Container and NDEF bytes arrive.
    ///
    /// An empty `NLEN = 0x0000` commits immediately once all 15 CC bytes and both `NLEN` header
    /// bytes are written, because `2 + 0 <= 2` (matching Android `NdefFormatable.format()`).
    fn complete_formatting_if_ready(&mut self) {
        let nlen = self.nlen_bytes();
        if let Some(progress) = self.format_progress
            && let Some(ndef_file_size) = progress.ndef_file_size
            && progress.cc_mask == CC_FULL_MASK
            && progress.ndef_header_mask == NLEN_HEADER_FULL_MASK
            && NLEN_HEADER_BYTES.saturating_add(nlen) <= progress.ndef_body_end
        {
            self.ndef_file_len = ndef_file_size;
            self.formatted = true;
            let [.., write_access] = self.cc_file;
            self.read_only = write_access == CC_ACCESS_DISABLED;
            self.clear_formatting_state();
        }
    }

    fn write_cc_file(&mut self, offset: usize, data: &[u8]) -> Result<(), FileWriteError> {
        let mut staged = self.cc_file;
        write_bounded_slice(&mut staged, offset, data)?;
        if self.read_only {
            return Err(FileWriteError::PermissionDenied);
        }
        if self.formatted
            && staged.get(..CC_WRITE_ACCESS_OFFSET) != self.cc_file.get(..CC_WRITE_ACCESS_OFFSET)
        {
            return Err(FileWriteError::PermissionDenied);
        }
        let [.., write_access] = staged;
        if !matches!(write_access, CC_ACCESS_DISABLED | CC_ACCESS_GRANTED) {
            return Err(FileWriteError::PermissionDenied);
        }
        self.cc_file = staged;
        if self.formatted && write_access == CC_ACCESS_DISABLED {
            self.read_only = true;
        }
        Ok(())
    }

    fn encode_tx<T: TryInto<rf::RfPacket>>(&mut self, pkt: T, what: &str) -> Option<rf::RfPacket>
    where
        T::Error: fmt::Display,
    {
        match pkt.try_into() {
            Ok(packet) => {
                self.tx_count = self.tx_count.saturating_add(1);
                Some(packet)
            }
            Err(error) => {
                debug!("failed to encode T4AT {what}: {error}");
                None
            }
        }
    }

    /// Creates a validated Type 4A tag state machine.
    ///
    /// `config.ndef_message` is still capacity-validated and silently ignored when
    /// `config.formatted` is `false`.
    pub fn try_new(config: &T4atConfig<'_>) -> Result<Self, T4atError> {
        validate_uid(config.uid)?;
        if config.ndef_message.len() > MAX_T4AT_NDEF_MESSAGE_BYTES {
            return Err(T4atError::NdefTooLarge {
                len_bytes: config.ndef_message.len(),
                max_bytes: MAX_T4AT_NDEF_MESSAGE_BYTES,
            });
        }
        let cc_file = if config.formatted {
            Self::build_cc_file(config.read_only)
        } else {
            [0u8; CC_FILE_LEN]
        };
        let mut this = Self {
            rf_id: config.rf_id,
            uid: config.uid.to_vec(),
            visible: config.visible,
            read_only: config.read_only,
            formatted: config.formatted,
            fault_trigger: config.fault_trigger,
            apdu_count: 0,
            tx_count: 0,
            rx_count: 0,
            active_reader: None,
            activation_seq: 0,
            cc_file,
            e104_file: [0u8; MAX_T4AT_NDEF_FILE_CAPACITY],
            ndef_file_len: MAX_T4AT_NDEF_FILE_CAPACITY,
            selected_file: SelectedFile::None,
            selected_desfire_app: DesfireApp::Picc,
            desfire_step: DesfireStep::Idle,
            format_progress: None,
        };
        if config.formatted {
            this.write_e104_ndef(config.ndef_message)?;
        }
        Ok(this)
    }

    /// Updates the Casimir RF endpoint identifier assigned to this tag.
    pub fn set_rf_id(&mut self, rf_id: u16) {
        self.rf_id = rf_id;
    }

    /// Returns the Casimir RF endpoint identifier assigned to this tag.
    pub fn rf_id(&self) -> u16 {
        self.rf_id
    }

    /// Returns the validated ISO 14443-3A UID bytes of the tag.
    pub fn uid_bytes(&self) -> &[u8] {
        &self.uid
    }

    /// Returns the active reader endpoint ID, if an ISO-DEP session is active.
    pub fn active_reader(&self) -> Option<u16> {
        self.active_reader
    }

    /// Returns the active reader endpoint ID and monotonic activation sequence number.
    pub fn active_reader_with_seq(&self) -> Option<(u16, u64)> {
        self.active_reader.map(|reader_id| (reader_id, self.activation_seq))
    }

    /// Releases `expected_reader` silently without emitting an RF deactivation packet.
    pub fn release_active_reader(&mut self, expected_reader: u16) {
        if self.active_reader == Some(expected_reader) {
            self.active_reader = None;
            self.reset_session_state();
        }
    }

    /// Processes an inbound Casimir RF packet and returns an optional response packet.
    pub fn handle_packet(&mut self, packet: &rf::RfPacket) -> Option<rf::RfPacket> {
        let is_broadcast = packet.receiver() == u16::MAX;
        if !self.visible
            || packet.sender() == self.rf_id
            || (!is_broadcast && packet.receiver() != self.rf_id)
        {
            return None;
        }
        let child = match packet.specialize() {
            Ok(c) => c,
            Err(error) => {
                debug!("failed to specialize RF packet: {error}");
                return None;
            }
        };

        match child {
            rf::RfPacketChild::PollCommand(cmd) => self.handle_poll_command(&cmd),
            rf::RfPacketChild::IsoDepT4ATSelectCommand(cmd) if !is_broadcast => {
                self.handle_select_command(&cmd)
            }
            rf::RfPacketChild::DeactivateNotification(cmd) if !is_broadcast => {
                self.handle_deactivate_notification(&cmd)
            }
            rf::RfPacketChild::Data(cmd) if !is_broadcast => self.handle_data_command(&cmd),
            _ => None,
        }
    }

    /// Deactivates the currently active reader session and emits a `DeactivateNotification`.
    pub fn deactivate_active_reader(
        &mut self,
        reason: rf::DeactivateReason,
    ) -> Option<rf::RfPacket> {
        let reader_id = self.active_reader.take()?;
        self.reset_session_state();
        self.encode_tx(
            rf::DeactivateNotification {
                sender: self.rf_id,
                receiver: reader_id,
                technology: rf::Technology::NfcA,
                protocol: rf::Protocol::IsoDep,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: RF_POWER_LEVEL_NOMINAL,
                type_: rf::DeactivateType::Discovery,
                reason,
            },
            "deactivate notification",
        )
    }

    /// Applies an in-place configuration update to the tag state machine.
    ///
    /// Setting `visible` to `Some(false)` silently clears `active_reader` without emitting a
    /// [`rf::DeactivateNotification`]. Setting `formatted` to `Some(false)` clears files while
    /// preserving `active_reader` and `apdu_count`, whereas `formatted: Some(true)` is a no-op
    /// when already formatted. `ndef_message` is capacity-validated upfront and silently ignored
    /// if the tag remains unformatted. Setting `read_only` to `Some(true)` aborts any
    /// in-progress formatting, and `fault_trigger: Some(...)` resets `apdu_count` to `0`.
    pub fn apply_update(&mut self, patch: &T4atUpdate<'_>) -> Result<(), T4atError> {
        let max_bytes = if self.formatted && patch.formatted != Some(false) {
            self.ndef_message_capacity()
        } else {
            MAX_T4AT_NDEF_MESSAGE_BYTES
        };
        if let Some(raw_ndef) = patch.ndef_message
            && raw_ndef.len() > max_bytes
        {
            return Err(T4atError::NdefTooLarge { len_bytes: raw_ndef.len(), max_bytes });
        }

        if let Some(visible) = patch.visible {
            self.visible = visible;
            if !visible {
                self.reset_session_state();
                self.active_reader = None;
            }
        }
        if let Some(next_trigger) = patch.fault_trigger {
            self.fault_trigger = next_trigger;
            self.apdu_count = 0;
        }
        if let Some(read_only) = patch.read_only {
            self.read_only = read_only;
            if self.formatted {
                let [.., write_access] = &mut self.cc_file;
                *write_access = if read_only { CC_ACCESS_DISABLED } else { CC_ACCESS_GRANTED };
            }
            if read_only {
                self.clear_formatting_state();
            }
        }
        match patch.formatted {
            Some(false) => {
                self.formatted = false;
                self.clear_protocol_state();
            }
            Some(true) if !self.formatted => {
                self.clear_formatting_state();
                self.formatted = true;
                self.cc_file = Self::build_cc_file(self.read_only);
            }
            Some(true) | None => {}
        }
        if let (true, Some(raw_ndef)) = (self.formatted, patch.ndef_message) {
            self.write_e104_ndef(raw_ndef)?;
        }

        Ok(())
    }

    /// Returns the live NDEF message bytes stored in `0xE104`, or `&[]` when unformatted.
    pub fn live_ndef_bytes(&self) -> &[u8] {
        if !self.formatted {
            return &[];
        }
        let end = self.clamped_e104_end();
        if end > NLEN_HEADER_BYTES {
            self.e104_file.get(NLEN_HEADER_BYTES..end).unwrap_or(&[])
        } else {
            &[]
        }
    }

    /// Returns whether the tag currently responds to RF commands.
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Returns whether the tag's Capability Container locks NDEF writes.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Returns whether the tag has a formatted Type 4A NDEF file system.
    pub fn is_formatted(&self) -> bool {
        self.formatted
    }

    /// Returns the currently armed fault trigger.
    pub fn fault_trigger(&self) -> FaultTrigger {
        self.fault_trigger
    }

    /// Returns the total RF frames transmitted by this tag.
    pub fn tx_count(&self) -> u32 {
        self.tx_count
    }

    /// Returns the total RF frames received by this tag.
    pub fn rx_count(&self) -> u32 {
        self.rx_count
    }

    fn handle_poll_command(&mut self, cmd: &rf::PollCommand) -> Option<rf::RfPacket> {
        if cmd.technology() != rf::Technology::NfcA {
            return None;
        }
        if self.active_reader.is_some_and(|active| active != cmd.sender()) {
            return None;
        }
        if self.active_reader == Some(cmd.sender()) {
            self.active_reader = None;
            self.reset_session_state();
        }

        let bit_frame_sdd =
            if self.uid.len() == UID_SINGLE_LEN { BIT_FRAME_SDD_B4 } else { BIT_FRAME_SDD_B3 };
        self.rx_count = self.rx_count.saturating_add(1);

        self.encode_tx(
            rf::NfcAPollResponse {
                sender: self.rf_id,
                receiver: cmd.sender(),
                protocol: rf::Protocol::IsoDep,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: RF_POWER_LEVEL_NOMINAL,
                nfcid1: self.uid.clone(),
                int_protocol: INT_PROTOCOL_ISO_DEP,
                platform_config: PLATFORM_CONFIG_DESFIRE,
                bit_frame_sdd,
            },
            "poll response",
        )
    }

    fn handle_select_command(&mut self, cmd: &rf::IsoDepT4ATSelectCommand) -> Option<rf::RfPacket> {
        if self.active_reader.is_some_and(|active| active != cmd.sender()) {
            return None;
        }
        self.active_reader = Some(cmd.sender());
        self.activation_seq = self.activation_seq.wrapping_add(1);
        self.reset_session_state();
        self.rx_count = self.rx_count.saturating_add(1);

        self.encode_tx(
            rf::IsoDepT4ATSelectResponse {
                sender: self.rf_id,
                receiver: cmd.sender(),
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: RF_POWER_LEVEL_NOMINAL,
                rats_response: DESFIRE_ATS_RESPONSE.to_vec(),
            },
            "select response",
        )
    }

    fn handle_deactivate_notification(
        &mut self,
        cmd: &rf::DeactivateNotification,
    ) -> Option<rf::RfPacket> {
        if self.active_reader == Some(cmd.sender()) {
            self.rx_count = self.rx_count.saturating_add(1);
            self.active_reader = None;
            self.reset_session_state();
        }
        None
    }

    fn handle_select_apdu(&mut self, apdu: &ParsedApdu<'_>) -> Vec<u8> {
        if apdu.p2 != P2_SELECT_FIRST_OR_ONLY && apdu.p2 != P2_SELECT_NO_FCI {
            return SW_INCORRECT_P1P2.to_vec();
        }
        if apdu.p1 == P1_SELECT_BY_DF_NAME {
            if !self.formatted {
                return SW_FILE_NOT_FOUND.to_vec();
            }
            if apdu.data == T4T_V2_APP_ID || apdu.data == T4T_V1_APP_ID {
                self.selected_file = SelectedFile::App;
                SW_OK.to_vec()
            } else {
                SW_FILE_NOT_FOUND.to_vec()
            }
        } else if apdu.p1 == P1_SELECT_BY_EF_ID {
            if apdu.data.len() != EF_FILE_ID_LEN {
                return SW_WRONG_LENGTH.to_vec();
            }
            if !self.formatted {
                return SW_FILE_NOT_FOUND.to_vec();
            }
            if apdu.data == CC_FILE_ID {
                self.selected_file = SelectedFile::Cc;
                SW_OK.to_vec()
            } else if apdu.data == NDEF_FILE_ID {
                self.selected_file = SelectedFile::Ndef;
                SW_OK.to_vec()
            } else {
                SW_FILE_NOT_FOUND.to_vec()
            }
        } else {
            SW_INCORRECT_P1P2.to_vec()
        }
    }

    fn handle_read_binary_apdu(&self, apdu: &ParsedApdu<'_>) -> Vec<u8> {
        if !self.formatted {
            return SW_FILE_NOT_FOUND.to_vec();
        }
        if !apdu.data.is_empty() {
            return SW_WRONG_LENGTH.to_vec();
        }
        let target_file: &[u8] = match self.selected_file {
            SelectedFile::Cc => &self.cc_file,
            SelectedFile::Ndef => self.e104_file.get(..self.ndef_file_len).unwrap_or(&[]),
            SelectedFile::None | SelectedFile::App => return SW_FILE_NOT_FOUND.to_vec(),
        };
        let offset = usize::from(u16::from_be_bytes([apdu.p1, apdu.p2]));
        if offset >= target_file.len() {
            return SW_WRONG_P1P2.to_vec();
        }
        let req_le = apdu.le.unwrap_or(DEFAULT_READ_BINARY_LE);
        let end = target_file.len().min(offset.saturating_add(req_le));
        let slice = target_file.get(offset..end).unwrap_or(&[]);
        with_sw(slice, SW_OK)
    }

    fn handle_update_binary_apdu(&mut self, apdu: &ParsedApdu<'_>) -> Result<Vec<u8>, [u8; 2]> {
        if !self.formatted {
            return Err(SW_FILE_NOT_FOUND);
        }
        if self.read_only {
            return Err(SW_CONDITIONS_NOT_SATISFIED);
        }
        if apdu.data.is_empty() {
            return Err(SW_WRONG_LENGTH);
        }
        let offset = usize::from(u16::from_be_bytes([apdu.p1, apdu.p2]));
        match self.selected_file {
            SelectedFile::Cc => {
                self.write_cc_file(offset, apdu.data).map_err(FileWriteError::to_iso_sw)?;
            }
            SelectedFile::Ndef => {
                let Some(ndef_buf) = self.e104_file.get_mut(..self.ndef_file_len) else {
                    return Err(SW_WRONG_P1P2);
                };
                write_bounded_slice(ndef_buf, offset, apdu.data)
                    .map_err(FileWriteError::to_iso_sw)?;
            }
            SelectedFile::None | SelectedFile::App => return Err(SW_FILE_NOT_FOUND),
        }
        Ok(SW_OK.to_vec())
    }

    fn process_apdu(&mut self, parsed: &ParsedApdu<'_>) -> Vec<u8> {
        if parsed.cla == CLA_DESFIRE {
            return self.handle_desfire_apdu(parsed).unwrap_or_else(|sw| {
                if !(parsed.ins == DESFIRE_INS_CREATE_DATA_FILE && sw == DESFIRE_SW_DUPLICATE_ERROR)
                {
                    self.clear_formatting_state();
                }
                sw.to_vec()
            });
        }

        self.clear_formatting_state();
        self.selected_desfire_app = DesfireApp::Picc;
        self.desfire_step = DesfireStep::Idle;
        if parsed.cla == CLA_STANDARD {
            match parsed.ins {
                INS_SELECT => self.handle_select_apdu(parsed),
                INS_READ_BINARY => self.handle_read_binary_apdu(parsed),
                INS_UPDATE_BINARY => {
                    self.handle_update_binary_apdu(parsed).unwrap_or_else(|sw| sw.to_vec())
                }
                _ => SW_INS_NOT_SUPPORTED.to_vec(),
            }
        } else {
            SW_CLA_NOT_SUPPORTED.to_vec()
        }
    }

    fn handle_data_command(&mut self, cmd: &rf::Data) -> Option<rf::RfPacket> {
        if self.active_reader != Some(cmd.sender())
            || cmd.technology() != rf::Technology::NfcA
            || cmd.protocol() != rf::Protocol::IsoDep
        {
            return None;
        }

        self.rx_count = self.rx_count.saturating_add(1);
        let payload = if cmd.data().is_empty() {
            Vec::new()
        } else {
            self.apdu_count = self.apdu_count.saturating_add(1);
            let parsed = parse_apdu(cmd.data());
            let trigger_link_loss = match self.fault_trigger {
                FaultTrigger::None => false,
                FaultTrigger::OnNextApdu => true,
                FaultTrigger::OnFirstWrite => parsed.as_ref().is_ok_and(is_write_apdu),
                FaultTrigger::AfterNApdus(n) => self.apdu_count > n,
            };
            if trigger_link_loss {
                self.fault_trigger = FaultTrigger::None;
                self.visible = false;
                return self.deactivate_active_reader(rf::DeactivateReason::RfLinkLoss);
            }
            match parsed {
                Ok(ref parsed) => self.process_apdu(parsed),
                Err(sw) => {
                    self.clear_formatting_state();
                    self.desfire_step = DesfireStep::Idle;
                    if cmd.data().first() == Some(&CLA_DESFIRE) {
                        DESFIRE_SW_LENGTH_ERROR.to_vec()
                    } else {
                        self.selected_desfire_app = DesfireApp::Picc;
                        sw.to_vec()
                    }
                }
            }
        };

        self.encode_tx(
            rf::Data {
                sender: self.rf_id,
                receiver: cmd.sender(),
                technology: rf::Technology::NfcA,
                protocol: rf::Protocol::IsoDep,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: RF_POWER_LEVEL_NOMINAL,
                data: payload,
            },
            "data packet",
        )
    }
}

#[cfg(test)]
mod tests;
