// Copyright 2023, The Android Open Source Project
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

use bytes::Bytes;
use std::collections::HashMap;

use crate::packets::nci;

#[derive(thiserror::Error, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConfigError {
    #[error("unknown config parameter ID: {0:?}")]
    UnknownParameter(nci::ConfigParameterId),
    #[error("read-only config parameter: {0:?}")]
    ReadOnlyParameter(nci::ConfigParameterId),
    #[error("invalid {id:?} length: expected {expected}, got {actual}")]
    InvalidLength { id: nci::ConfigParameterId, expected: usize, actual: usize },
}

type Result<T> = std::result::Result<T, ConfigError>;

const DEFAULT_TOTAL_DURATION: u16 = 1000;
const CON_DISCOVERY_PARAM_POLL_ENABLE: u8 = 0x01; // [NCI] Table 47: bit 0 enables Poll Mode.
const DEFAULT_CON_DISCOVERY_PARAM: u8 = CON_DISCOVERY_PARAM_POLL_ENABLE;
const DEFAULT_LA_BIT_FRAME_SDD: u8 = 0x10;
const DEFAULT_LA_PLATFORM_CONFIG: u8 = 0x0c;
const DEFAULT_LA_SEL_INFO: u8 = 0x60; // Supports ISO-DEP and NFC-DEP.
const DEFAULT_LA_NFCID1: [u8; 4] = [0x08, 0x00, 0x00, 0x00];
const DEFAULT_LI_A_RATS_TB1: u8 = 0x70;
const DEFAULT_LI_A_RATS_TC1: u8 = 0x02;
const DEFAULT_RF_FIELD_INFO: u8 = 0x00;
const DEFAULT_T3T_IDENTIFIER: [u8; 18] = [0; 18];

/// Default NFCC configuration parameter values from the NCI specification.
/// See [NCI] Table 46: Common Parameters for Discovery Configuration.
const DEFAULTS: &[(nci::ConfigParameterId, &[u8])] = &[
    (nci::ConfigParameterId::TotalDuration, &DEFAULT_TOTAL_DURATION.to_le_bytes()),
    (nci::ConfigParameterId::ConDiscoveryParam, &[DEFAULT_CON_DISCOVERY_PARAM]), // [NCI] Table 47
    (nci::ConfigParameterId::PowerState, &[0x02]),
    (nci::ConfigParameterId::PaBailOut, &[0x00]),
    (nci::ConfigParameterId::PaDevicesLimit, &[0xff]),
    (nci::ConfigParameterId::PbAfi, &[0x00]),
    (nci::ConfigParameterId::PbBailOut, &[0x00]),
    (nci::ConfigParameterId::PbAttribParam1, &[0x00]),
    (nci::ConfigParameterId::PbSensbReqParam, &[0x00]), // [NCI] Table 26
    (nci::ConfigParameterId::PbDevicesLimit, &[0xff]),
    (nci::ConfigParameterId::PfBitRate, &[0x01]),
    (nci::ConfigParameterId::PfBailOut, &[0x00]),
    (nci::ConfigParameterId::PfDevicesLimit, &[0xff]),
    (nci::ConfigParameterId::PiBHInfo, &[]),
    (nci::ConfigParameterId::PiBitRate, &[0x00]),
    (nci::ConfigParameterId::PnNfcDepPsl, &[0x00]),
    (nci::ConfigParameterId::PnAtrReqGenBytes, &[]),
    (nci::ConfigParameterId::PnAtrReqConfig, &[0x30]), // [NCI] Table 30
    (nci::ConfigParameterId::PvDevicesLimit, &[0xff]),
    (nci::ConfigParameterId::LaBitFrameSdd, &[DEFAULT_LA_BIT_FRAME_SDD]),
    (nci::ConfigParameterId::LaPlatformConfig, &[DEFAULT_LA_PLATFORM_CONFIG]),
    (nci::ConfigParameterId::LaSelInfo, &[DEFAULT_LA_SEL_INFO]), // [NCI] Table 34
    (nci::ConfigParameterId::LaNfcid1, &DEFAULT_LA_NFCID1),
    (nci::ConfigParameterId::LbSensbInfo, &[0x01]), // [NCI] Table 36; supports ISO-DEP.
    (nci::ConfigParameterId::LbNfcid0, &[0x08, 0x00, 0x00, 0x00]),
    (nci::ConfigParameterId::LbApplicationData, &[0x00; 4]),
    (nci::ConfigParameterId::LbSfgi, &[0x00]),
    (nci::ConfigParameterId::LbFwiAdcFo, &[0x00]), // [NCI] Table 37
    (nci::ConfigParameterId::LbBitRate, &[0x00]),
    (nci::ConfigParameterId::LfT3tIdentifiers1, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers2, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers3, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers4, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers5, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers6, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers7, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers8, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers9, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers10, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers11, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers12, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers13, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers14, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers15, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tIdentifiers16, &DEFAULT_T3T_IDENTIFIER),
    (nci::ConfigParameterId::LfT3tPmmDefault, &[0xff; 8]),
    (nci::ConfigParameterId::LfT3tMax, &[16]),
    (nci::ConfigParameterId::LfT3tFlags, &[0x00; 2]),
    (nci::ConfigParameterId::LfT3tRdAllowed, &[0x00]),
    (nci::ConfigParameterId::LfProtocolType, &[0x02]), // [NCI] Table 39; supports NFC-DEP.
    (nci::ConfigParameterId::LiARatsTb1, &[DEFAULT_LI_A_RATS_TB1]),
    (nci::ConfigParameterId::LiAHistBy, &[]),
    (nci::ConfigParameterId::LiBHInfoResp, &[]),
    (nci::ConfigParameterId::LiABitRate, &[0x00]),
    (nci::ConfigParameterId::LiARatsTc1, &[DEFAULT_LI_A_RATS_TC1]),
    (nci::ConfigParameterId::LnWt, &[10]),
    (nci::ConfigParameterId::LnAtrResGenBytes, &[]),
    (nci::ConfigParameterId::LnAtrResConfig, &[0x30]),
    (nci::ConfigParameterId::PacmBitRate, &[0x01]),
    (nci::ConfigParameterId::RfFieldInfo, &[DEFAULT_RF_FIELD_INFO]), // [NCI] Table 23
    (nci::ConfigParameterId::RfNfceeAction, &[0x01]),
    (nci::ConfigParameterId::NfcdepOp, &[0x1f]), // [NCI] Table 101
    (nci::ConfigParameterId::LlcpVersion, &[0x00]), // [NCI] Table 115
    (nci::ConfigParameterId::NfccConfigControl, &[0x00]), // [NCI] Table 65
];

/// Dynamic store of NFCC configuration parameters initialized with NCI defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigParameters {
    values: HashMap<nci::ConfigParameterId, Bytes>,
}

impl ConfigParameters {
    pub(super) fn get(&self, id: nci::ConfigParameterId) -> Result<Vec<u8>> {
        self.values.get(&id).map(|value| value.to_vec()).ok_or(ConfigError::UnknownParameter(id))
    }

    pub(super) fn set(&mut self, id: nci::ConfigParameterId, value: &[u8]) -> Result<()> {
        let Some(slot) = self.values.get_mut(&id) else {
            return Err(ConfigError::UnknownParameter(id));
        };
        match id {
            nci::ConfigParameterId::LfT3tMax => return Err(ConfigError::ReadOnlyParameter(id)),
            nci::ConfigParameterId::PiBHInfo
            | nci::ConfigParameterId::PnAtrReqGenBytes
            | nci::ConfigParameterId::LaNfcid1
            | nci::ConfigParameterId::LiAHistBy
            | nci::ConfigParameterId::LiBHInfoResp
            | nci::ConfigParameterId::LnAtrResGenBytes => (),
            _ if value.len() != slot.len() => {
                return Err(ConfigError::InvalidLength {
                    id,
                    expected: slot.len(),
                    actual: value.len(),
                });
            }
            _ => (),
        }
        *slot = Bytes::copy_from_slice(value);
        Ok(())
    }

    fn get_u8(&self, id: nci::ConfigParameterId) -> Option<u8> {
        self.values.get(&id).and_then(|value| value.first().copied())
    }

    pub(super) fn is_polling_enabled(&self) -> bool {
        self.get_u8(nci::ConfigParameterId::ConDiscoveryParam)
            .unwrap_or(DEFAULT_CON_DISCOVERY_PARAM)
            & CON_DISCOVERY_PARAM_POLL_ENABLE
            != 0
    }

    pub(super) fn la_bit_frame_sdd(&self) -> u8 {
        self.get_u8(nci::ConfigParameterId::LaBitFrameSdd).unwrap_or(DEFAULT_LA_BIT_FRAME_SDD)
    }

    pub(super) fn la_platform_config(&self) -> u8 {
        self.get_u8(nci::ConfigParameterId::LaPlatformConfig).unwrap_or(DEFAULT_LA_PLATFORM_CONFIG)
    }

    pub(super) fn la_sel_info(&self) -> u8 {
        self.get_u8(nci::ConfigParameterId::LaSelInfo).unwrap_or(DEFAULT_LA_SEL_INFO)
    }

    pub(super) fn la_nfcid1(&self) -> &[u8] {
        self.values
            .get(&nci::ConfigParameterId::LaNfcid1)
            .map_or(DEFAULT_LA_NFCID1.as_slice(), Bytes::as_ref)
    }

    pub(super) fn li_a_rats_tb1(&self) -> u8 {
        self.get_u8(nci::ConfigParameterId::LiARatsTb1).unwrap_or(DEFAULT_LI_A_RATS_TB1)
    }

    pub(super) fn li_a_rats_tc1(&self) -> u8 {
        self.get_u8(nci::ConfigParameterId::LiARatsTc1).unwrap_or(DEFAULT_LI_A_RATS_TC1)
    }

    pub(super) fn li_a_hist_by(&self) -> &[u8] {
        self.values.get(&nci::ConfigParameterId::LiAHistBy).map_or(&[], Bytes::as_ref)
    }

    pub(super) fn rf_field_info(&self) -> u8 {
        self.get_u8(nci::ConfigParameterId::RfFieldInfo).unwrap_or(DEFAULT_RF_FIELD_INFO)
    }
}

impl Default for ConfigParameters {
    fn default() -> Self {
        let values = DEFAULTS.iter().map(|&(id, value)| (id, Bytes::from_static(value))).collect();
        ConfigParameters { values }
    }
}
