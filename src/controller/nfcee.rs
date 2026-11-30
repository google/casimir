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

use crate::packets::nci;
use anyhow::Result;
use log::{info, warn};

use super::{Controller, NfceeState};

impl Controller<'_> {
    pub(super) async fn nfcee_discover(&mut self, _cmd: nci::NfceeDiscoverCommand) -> Result<()> {
        info!("[{}] NFCEE_DISCOVER_CMD", self.id);

        self.send_control(nci::NfceeDiscoverResponse {
            status: nci::Status::Ok,
            number_of_nfcees: 1,
        })
        .await?;

        self.send_control(nci::NfceeDiscoverNotification {
            nfcee_id: nci::NfceeId::hci_nfcee(0x86),
            nfcee_status: nci::NfceeStatus::Disabled,
            supported_nfcee_protocols: vec![],
            nfcee_information: vec![nci::NfceeInformation {
                r#type: nci::NfceeInformationType::HostId,
                value: vec![0xc0],
            }],
            nfcee_supply_power: nci::NfceeSupplyPower::NfccHasNoControl,
        })
        .await?;

        Ok(())
    }

    pub(super) async fn nfcee_mode_set(&mut self, cmd: nci::NfceeModeSetCommand) -> Result<()> {
        info!("[{}] NFCEE_MODE_SET_CMD", self.id);
        info!("         NFCEE ID: {:?}", cmd.nfcee_id());
        info!("         NFCEE Mode: {:?}", cmd.nfcee_mode());

        if cmd.nfcee_id() != nci::NfceeId::hci_nfcee(0x86) {
            warn!("[{}] nfcee_mode_set with invalid nfcee_id", self.id);
            self.send_control(nci::NfceeModeSetResponse { status: nci::Status::Ok }).await?;
            return Ok(());
        }

        self.state.nfcee_state = match cmd.nfcee_mode() {
            nci::NfceeMode::Enable => NfceeState::Enabled,
            nci::NfceeMode::Disable => NfceeState::Disabled,
        };

        self.send_control(nci::NfceeModeSetResponse { status: nci::Status::Ok }).await?;

        self.send_control(nci::NfceeModeSetNotification { status: nci::Status::Ok }).await?;

        if self.state.nfcee_state == NfceeState::Enabled {
            // Android host stack expects this notification to know when the
            // NFCEE completes start-up. The list of information entries is
            // filled with defaults observed on real phones.
            self.send_data(nci::DataPacket {
                mt: nci::MessageType::Data,
                conn_id: nci::ConnId::StaticHci,
                cr: 0,
                payload: vec![0x81, 0x43, 0xc0, 0x01],
            })
            .await?;

            self.send_control(nci::RfNfceeDiscoveryReqNotification {
                information_entries: vec![
                    nci::InformationEntry {
                        r#type: nci::InformationEntryType::AddDiscoveryRequest,
                        nfcee_id: nci::NfceeId::hci_nfcee(0x86),
                        rf_technology_and_mode: nci::RfTechnologyAndMode::NfcFPassiveListenMode,
                        rf_protocol: nci::RfProtocolType::T3t,
                    },
                    nci::InformationEntry {
                        r#type: nci::InformationEntryType::AddDiscoveryRequest,
                        nfcee_id: nci::NfceeId::hci_nfcee(0x86),
                        rf_technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                        rf_protocol: nci::RfProtocolType::IsoDep,
                    },
                    nci::InformationEntry {
                        r#type: nci::InformationEntryType::AddDiscoveryRequest,
                        nfcee_id: nci::NfceeId::hci_nfcee(0x86),
                        rf_technology_and_mode: nci::RfTechnologyAndMode::NfcBPassiveListenMode,
                        rf_protocol: nci::RfProtocolType::IsoDep,
                    },
                ],
            })
            .await?;
        }

        Ok(())
    }
}
