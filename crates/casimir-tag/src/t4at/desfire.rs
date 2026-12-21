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

//! MIFARE DESFire EV1 native-wrapped (`CLA 0x90`) NDEF formatting state machine.

use super::{
    CC_FILE_LEN, FileWriteError, MAX_T4AT_NDEF_FILE_CAPACITY, NLEN_HEADER_BYTES, T4atTag, with_sw,
    write_bounded_slice,
};
use crate::apdu::ParsedApdu;

pub const CLA_DESFIRE: u8 = 0x90;
pub const DESFIRE_INS_GET_VERSION: u8 = 0x60;
pub const DESFIRE_INS_ADDITIONAL_FRAME: u8 = 0xAF;
pub const DESFIRE_INS_SELECT_APP: u8 = 0x5A;
pub const DESFIRE_INS_CREATE_APPLICATION: u8 = 0xCA;
pub const DESFIRE_INS_CREATE_DATA_FILE: u8 = 0xCD;
pub const DESFIRE_INS_WRITE_DATA: u8 = 0x3D;

pub const DESFIRE_SW_OK: [u8; 2] = [0x91, 0x00];
pub const DESFIRE_SW_ILLEGAL_COMMAND_CODE: [u8; 2] = [0x91, 0x1C];
pub const DESFIRE_SW_LENGTH_ERROR: [u8; 2] = [0x91, 0x7E];
pub const DESFIRE_SW_PERMISSION_DENIED: [u8; 2] = [0x91, 0x9D];
pub const DESFIRE_SW_PARAMETER_ERROR: [u8; 2] = [0x91, 0x9E];
pub const DESFIRE_SW_APPLICATION_NOT_FOUND: [u8; 2] = [0x91, 0xA0];
const DESFIRE_SW_ADDITIONAL_FRAME: [u8; 2] = [0x91, 0xAF];
pub const DESFIRE_SW_BOUNDARY_ERROR: [u8; 2] = [0x91, 0xBE];
pub const DESFIRE_SW_DUPLICATE_ERROR: [u8; 2] = [0x91, 0xDE];
pub const DESFIRE_SW_FILE_NOT_FOUND: [u8; 2] = [0x91, 0xF0];

const DESFIRE_HARDWARE_VERSION: [u8; 7] = [0x04, 0x01, 0x01, 0x01, 0x00, 0x18, 0x05];
const DESFIRE_SOFTWARE_VERSION: [u8; 7] = [0x04, 0x01, 0x01, 0x01, 0x04, 0x18, 0x05];
const DESFIRE_GET_VERSION_UID_FRAME_LEN: usize = 14;
const DESFIRE_GET_VERSION_UID_LEN: usize = 7;
const DESFIRE_APP_ID_LEN: usize = 3;
const DESFIRE_CREATE_APP_BASE_LEN: usize = 5;
const DESFIRE_CREATE_APP_EXT_MIN_LEN: usize = 7;
const DESFIRE_CREATE_APP_EXT_MAX_LEN: usize = 23;
const DESFIRE_ISO_FILE_ID_PRESENT_BIT: u8 = 0x20;
const DESFIRE_PICC_AID: [u8; DESFIRE_APP_ID_LEN] = [0x00, 0x00, 0x00];
const DESFIRE_NDEF_EV1_AID: [u8; DESFIRE_APP_ID_LEN] = [0x01, 0x00, 0x00];
pub const DESFIRE_WRITE_DATA_HEADER_LEN: usize = 7;

pub const DESFIRE_FILE_CC_EV1: u8 = 0x01;
pub const DESFIRE_FILE_NDEF_EV1: u8 = 0x02;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesfireApp {
    Picc,
    NdefEv1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesfireStep {
    Idle,
    SwVersion,
    UidFrame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesfireFormatProgress {
    cc_file_created: bool,
    pub ndef_file_size: Option<usize>,
    pub cc_mask: u16,
    pub ndef_header_mask: u8,
    pub ndef_body_end: usize,
}

impl DesfireFormatProgress {
    const fn new() -> Self {
        Self {
            cc_file_created: false,
            ndef_file_size: None,
            cc_mask: 0,
            ndef_header_mask: 0,
            ndef_body_end: NLEN_HEADER_BYTES,
        }
    }
}

pub fn is_desfire_write_ins(ins: u8) -> bool {
    matches!(
        ins,
        DESFIRE_INS_CREATE_APPLICATION | DESFIRE_INS_CREATE_DATA_FILE | DESFIRE_INS_WRITE_DATA
    )
}

impl T4atTag {
    fn create_desfire_application(&mut self, apdu: &ParsedApdu<'_>) -> Result<(), [u8; 2]> {
        if self.is_read_only() {
            return Err(DESFIRE_SW_PERMISSION_DENIED);
        }
        if apdu.data.len() != DESFIRE_CREATE_APP_BASE_LEN
            && !(DESFIRE_CREATE_APP_EXT_MIN_LEN..=DESFIRE_CREATE_APP_EXT_MAX_LEN)
                .contains(&apdu.data.len())
        {
            return Err(DESFIRE_SW_LENGTH_ERROR);
        }
        let Some((&[aid0, aid1, aid2, _key_sett1, key_sett2], extra)) =
            apdu.data.split_first_chunk::<DESFIRE_CREATE_APP_BASE_LEN>()
        else {
            return Err(DESFIRE_SW_LENGTH_ERROR);
        };
        if !extra.is_empty() && (key_sett2 & DESFIRE_ISO_FILE_ID_PRESENT_BIT) == 0 {
            return Err(DESFIRE_SW_PARAMETER_ERROR);
        }
        let aid = [aid0, aid1, aid2];
        if aid == DESFIRE_PICC_AID {
            return Err(DESFIRE_SW_DUPLICATE_ERROR);
        }
        if aid != DESFIRE_NDEF_EV1_AID {
            return Err(DESFIRE_SW_PARAMETER_ERROR);
        }
        if self.is_formatted() {
            return Err(DESFIRE_SW_DUPLICATE_ERROR);
        }
        self.clear_formatting_state();
        self.format_progress = Some(DesfireFormatProgress::new());
        Ok(())
    }

    fn create_desfire_data_file(&mut self, apdu: &ParsedApdu<'_>) -> Result<(), [u8; 2]> {
        if self.is_read_only() {
            return Err(DESFIRE_SW_PERMISSION_DENIED);
        }
        if self.selected_desfire_app != DesfireApp::NdefEv1 {
            return Err(DESFIRE_SW_APPLICATION_NOT_FOUND);
        }
        // 7-byte legacy format (without ISO File ID) or 9-byte EV1 format (with 2-byte ISO File ID).
        let ([file_no, _, _, _, s0, s1, s2] | [file_no, _, _, _, _, _, s0, s1, s2]) = *apdu.data
        else {
            return Err(DESFIRE_SW_LENGTH_ERROR);
        };
        let Ok(file_size) = usize::try_from(u32::from_le_bytes([s0, s1, s2, 0])) else {
            return Err(DESFIRE_SW_LENGTH_ERROR);
        };
        match file_no {
            DESFIRE_FILE_CC_EV1 if file_size == CC_FILE_LEN => {}
            DESFIRE_FILE_NDEF_EV1
                if (NLEN_HEADER_BYTES..=MAX_T4AT_NDEF_FILE_CAPACITY).contains(&file_size) => {}
            _ => return Err(DESFIRE_SW_PARAMETER_ERROR),
        }
        if self.is_formatted() {
            return Err(DESFIRE_SW_DUPLICATE_ERROR);
        }
        let Some(progress) = &mut self.format_progress else {
            return Err(DESFIRE_SW_APPLICATION_NOT_FOUND);
        };
        match file_no {
            DESFIRE_FILE_CC_EV1 => {
                if progress.cc_file_created {
                    return Err(DESFIRE_SW_DUPLICATE_ERROR);
                }
                progress.cc_file_created = true;
            }
            DESFIRE_FILE_NDEF_EV1 => {
                if progress.ndef_file_size.is_some() {
                    return Err(DESFIRE_SW_DUPLICATE_ERROR);
                }
                progress.ndef_file_size = Some(file_size);
            }
            _ => return Err(DESFIRE_SW_PARAMETER_ERROR),
        }
        Ok(())
    }

    fn write_desfire_data(&mut self, apdu: &ParsedApdu<'_>) -> Result<(), [u8; 2]> {
        if self.is_read_only() {
            return Err(DESFIRE_SW_PERMISSION_DENIED);
        }
        if self.selected_desfire_app != DesfireApp::NdefEv1
            || (!self.is_formatted() && self.format_progress.is_none())
        {
            return Err(DESFIRE_SW_FILE_NOT_FOUND);
        }
        let Some((&[file_no, off0, off1, off2, len0, len1, len2], write_bytes)) =
            apdu.data.split_first_chunk::<DESFIRE_WRITE_DATA_HEADER_LEN>()
        else {
            return Err(DESFIRE_SW_LENGTH_ERROR);
        };
        let Ok(offset) = usize::try_from(u32::from_le_bytes([off0, off1, off2, 0])) else {
            return Err(DESFIRE_SW_LENGTH_ERROR);
        };
        let Ok(declared_len) = usize::try_from(u32::from_le_bytes([len0, len1, len2, 0])) else {
            return Err(DESFIRE_SW_LENGTH_ERROR);
        };
        if declared_len == 0 || write_bytes.len() != declared_len {
            return Err(DESFIRE_SW_LENGTH_ERROR);
        }

        match file_no {
            DESFIRE_FILE_CC_EV1 => {
                if !self.is_formatted() && self.format_progress.is_none_or(|p| !p.cc_file_created) {
                    return Err(DESFIRE_SW_FILE_NOT_FOUND);
                }
                self.write_cc_file(offset, write_bytes).map_err(FileWriteError::to_desfire_sw)?;
                if !self.is_formatted()
                    && let Some(progress) = &mut self.format_progress
                {
                    let end = offset.saturating_add(write_bytes.len()).min(CC_FILE_LEN);
                    for i in offset..end {
                        progress.cc_mask |= 1u16 << i;
                    }
                }
            }
            DESFIRE_FILE_NDEF_EV1 => {
                let ndef_len = if self.is_formatted() {
                    self.ndef_file_len
                } else {
                    let Some(size) = self.format_progress.and_then(|p| p.ndef_file_size) else {
                        return Err(DESFIRE_SW_FILE_NOT_FOUND);
                    };
                    size
                };
                let Some(ndef_buf) = self.e104_file.get_mut(..ndef_len) else {
                    return Err(DESFIRE_SW_BOUNDARY_ERROR);
                };
                write_bounded_slice(ndef_buf, offset, write_bytes)
                    .map_err(FileWriteError::to_desfire_sw)?;
                if !self.is_formatted()
                    && let Some(progress) = &mut self.format_progress
                {
                    let end = offset.saturating_add(write_bytes.len());
                    for i in offset..end.min(NLEN_HEADER_BYTES) {
                        progress.ndef_header_mask |= 1u8 << i;
                    }
                    if end > NLEN_HEADER_BYTES && offset <= progress.ndef_body_end {
                        progress.ndef_body_end = progress.ndef_body_end.max(end);
                    }
                }
            }
            _ => return Err(DESFIRE_SW_FILE_NOT_FOUND),
        }
        self.complete_formatting_if_ready();
        Ok(())
    }

    pub(super) fn handle_desfire_apdu(
        &mut self,
        apdu: &ParsedApdu<'_>,
    ) -> Result<Vec<u8>, [u8; 2]> {
        let prev_step = std::mem::replace(&mut self.desfire_step, DesfireStep::Idle);
        if matches!(apdu.ins, DESFIRE_INS_GET_VERSION | DESFIRE_INS_ADDITIONAL_FRAME)
            && !apdu.data.is_empty()
        {
            return Err(DESFIRE_SW_LENGTH_ERROR);
        }

        match apdu.ins {
            DESFIRE_INS_GET_VERSION => {
                self.desfire_step = DesfireStep::SwVersion;
                Ok(with_sw(&DESFIRE_HARDWARE_VERSION, DESFIRE_SW_ADDITIONAL_FRAME))
            }
            DESFIRE_INS_ADDITIONAL_FRAME => match prev_step {
                DesfireStep::SwVersion => {
                    self.desfire_step = DesfireStep::UidFrame;
                    Ok(with_sw(&DESFIRE_SOFTWARE_VERSION, DESFIRE_SW_ADDITIONAL_FRAME))
                }
                DesfireStep::UidFrame => {
                    let mut frame = [0u8; DESFIRE_GET_VERSION_UID_FRAME_LEN];
                    let uid = self.uid_bytes();
                    let copy_len = uid.len().min(DESFIRE_GET_VERSION_UID_LEN);
                    if let (Some(dest), Some(src)) =
                        (frame.get_mut(..copy_len), uid.get(..copy_len))
                    {
                        dest.copy_from_slice(src);
                    }
                    Ok(with_sw(&frame, DESFIRE_SW_OK))
                }
                DesfireStep::Idle => Err(DESFIRE_SW_ILLEGAL_COMMAND_CODE),
            },
            DESFIRE_INS_SELECT_APP => {
                if apdu.data.len() != DESFIRE_APP_ID_LEN {
                    return Err(DESFIRE_SW_LENGTH_ERROR);
                }
                if apdu.data == DESFIRE_PICC_AID {
                    self.selected_desfire_app = DesfireApp::Picc;
                } else if (self.is_formatted() || self.format_progress.is_some())
                    && apdu.data == DESFIRE_NDEF_EV1_AID
                {
                    self.selected_desfire_app = DesfireApp::NdefEv1;
                } else {
                    return Err(DESFIRE_SW_APPLICATION_NOT_FOUND);
                }
                self.clear_selected_file();
                Ok(DESFIRE_SW_OK.to_vec())
            }
            DESFIRE_INS_CREATE_APPLICATION => {
                self.create_desfire_application(apdu).map(|()| DESFIRE_SW_OK.to_vec())
            }
            DESFIRE_INS_CREATE_DATA_FILE => {
                self.create_desfire_data_file(apdu).map(|()| DESFIRE_SW_OK.to_vec())
            }
            DESFIRE_INS_WRITE_DATA => {
                self.write_desfire_data(apdu).map(|()| DESFIRE_SW_OK.to_vec())
            }
            _ => Err(DESFIRE_SW_ILLEGAL_COMMAND_CODE),
        }
    }
}
