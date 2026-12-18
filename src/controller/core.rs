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
use log::{info, warn};
use std::convert::TryFrom;
use std::time::Duration;

use super::{ConfigParameters, Controller, LogicalConnection, Result, RfState};

const NCI_VERSION: nci::NciVersion = nci::NciVersion::Version20;
const MANUFACTURER_ID: u8 = 0x02;
const MANUFACTURER_SPECIFIC_INFORMATION: [u8; 26] =
    [5, 3, 3, 19, 4, 25, 1, 7, 0, 0, 68, 100, 214, 0, 0, 90, 172, 0, 0, 0, 1, 44, 176, 153, 243, 0];

pub(super) const MAX_LOGICAL_CONNECTIONS: u8 = 2;
pub(super) const MAX_ROUTING_TABLE_SIZE: u16 = 512;
const MAX_CONTROL_PACKET_PAYLOAD_SIZE: u8 = 255;
pub(super) const MAX_DATA_PACKET_PAYLOAD_SIZE: u8 = 255;
const NUMBER_OF_CREDITS: u8 = 1;
const MAX_NFCV_RF_FRAME_SIZE: u16 = 512;

impl Controller {
    pub(super) fn core_reset(&mut self, cmd: &nci::CoreResetCommand) -> Result<()> {
        info!("[{}] CORE_RESET_CMD", self.id);
        info!("         ResetType: {:?}", cmd.reset_type());

        match cmd.reset_type() {
            nci::ResetType::KeepConfig => (),
            nci::ResetType::ResetConfig => {
                self.state.config_parameters = ConfigParameters::default();
                self.state.listen_routing_table.clear();
                self.state.exit_frames.clear();
                self.state.exit_frame_timeout = Duration::ZERO;
            }
        }

        self.state.logical_connections.fill(None);

        self.state.discover_map.clear();
        self.state.discover_configuration.clear();
        self.state.rf_state = RfState::Idle;
        self.state.rf_poll_responses.clear();
        for segments in &mut self.state.data_segments {
            segments.clear();
        }
        self.state.pending_listen_routing_table.clear();
        self.state.power_sub_state = nci::PowerState::SwitchedOnState;
        self.state.passive_observe_mode = u8::from(nci::PassiveObserveMode::Disable);
        self.state.last_observe_mode_state = None;
        self.state.exit_frame_start_time = None;
        self.clear_discovery_timers();

        self.send_control(nci::CoreResetResponse { status: nci::Status::Ok })?;

        self.send_control(nci::CoreResetNotification {
            trigger: nci::ResetTrigger::ResetCommand,
            config_status: match cmd.reset_type() {
                nci::ResetType::KeepConfig => nci::ConfigStatus::ConfigKept,
                nci::ResetType::ResetConfig => nci::ConfigStatus::ConfigReset,
            },
            nci_version: NCI_VERSION,
            manufacturer_id: MANUFACTURER_ID,
            manufacturer_specific_information: MANUFACTURER_SPECIFIC_INFORMATION.to_vec(),
        })?;

        Ok(())
    }

    pub(super) fn core_init(&mut self, _cmd: nci::CoreInitCommand) -> Result<()> {
        info!("[{}] CORE_INIT_CMD", self.id);

        self.send_control(nci::CoreInitResponse {
            status: nci::Status::Ok,
            nfcc_features: nci::NfccFeatures {
                discovery_frequency_configuration: nci::FeatureFlag::Disabled,
                discovery_configuration_mode: nci::DiscoveryConfigurationMode::DhOnly,
                hci_network_support: nci::FeatureFlag::Enabled,
                active_communication_mode: nci::FeatureFlag::Enabled,
                technology_based_routing: nci::FeatureFlag::Enabled,
                protocol_based_routing: nci::FeatureFlag::Enabled,
                aid_based_routing: nci::FeatureFlag::Enabled,
                system_code_based_routing: nci::FeatureFlag::Enabled,
                apdu_pattern_based_routing: nci::FeatureFlag::Enabled,
                forced_nfcee_routing: nci::FeatureFlag::Enabled,
                battery_off_state: nci::FeatureFlag::Disabled,
                switched_off_state: nci::FeatureFlag::Enabled,
                switched_on_substates: nci::FeatureFlag::Enabled,
                rf_configuration_in_switched_off_state: nci::FeatureFlag::Disabled,
                proprietary_capabilities: 0,
            },
            max_logical_connections: MAX_LOGICAL_CONNECTIONS,
            max_routing_table_size: MAX_ROUTING_TABLE_SIZE,
            max_control_packet_payload_size: MAX_CONTROL_PACKET_PAYLOAD_SIZE,
            max_data_packet_payload_size: MAX_DATA_PACKET_PAYLOAD_SIZE,
            number_of_credits: NUMBER_OF_CREDITS,
            max_nfcv_rf_frame_size: MAX_NFCV_RF_FRAME_SIZE,
            supported_rf_interfaces: vec![
                nci::RfInterface { interface: nci::RfInterfaceType::Frame, extensions: vec![] },
                nci::RfInterface { interface: nci::RfInterfaceType::IsoDep, extensions: vec![] },
                nci::RfInterface { interface: nci::RfInterfaceType::NfcDep, extensions: vec![] },
                nci::RfInterface {
                    interface: nci::RfInterfaceType::NfceeDirect,
                    extensions: vec![],
                },
            ],
        })?;

        Ok(())
    }

    pub(super) fn core_set_config(&mut self, cmd: &nci::CoreSetConfigCommand) -> Result<()> {
        info!("[{}] CORE_SET_CONFIG_CMD", self.id);

        let invalid_parameters: Vec<_> = cmd
            .parameters()
            .iter()
            .filter_map(|parameter| {
                info!("         Type: {:?}", parameter.id);
                info!("         Value: {:?}", parameter.value);
                match parameter.id {
                    nci::ConfigParameterId::Rfu(_) => Some(parameter.id),
                    // TODO(henrichataing):
                    // [NCI] 5.2.1 State RFST_IDLE
                    // Unless otherwise specified, discovery related configuration
                    // defined in Sections 6.1, 6.2, 6.3 and 7.1 SHALL only be set
                    // while in IDLE state.
                    //
                    // Respond with Semantic Error as indicated by
                    // [NCI] 3.2.2 Exception Handling for Control Messages
                    // An unexpected Command SHALL NOT cause any action by the NFCC.
                    // Unless otherwise specified, the NFCC SHALL send a Response
                    // with a Status value of STATUS_SEMANTIC_ERROR and no
                    // additional fields.
                    _ => self
                        .state
                        .config_parameters
                        .set(parameter.id, &parameter.value)
                        .is_err()
                        .then_some(parameter.id),
                }
            })
            .collect();

        self.send_control(nci::CoreSetConfigResponse {
            status: if invalid_parameters.is_empty() {
                // A Status of STATUS_OK SHALL indicate that all configuration parameters
                // have been set to these new values in the NFCC.
                nci::Status::Ok
            } else {
                // If the DH tries to set a parameter that is not applicable for the NFCC,
                // the NFCC SHALL respond with a CORE_SET_CONFIG_RSP with a Status field
                // of STATUS_INVALID_PARAM and including one or more invalid Parameter ID(s).
                // All other configuration parameters SHALL have been set to the new values
                // in the NFCC.
                warn!(
                    "[{}] rejecting unknown configuration parameter ids: {:?}",
                    self.id, invalid_parameters
                );
                nci::Status::InvalidParam
            },
            parameters: invalid_parameters,
        })?;

        Ok(())
    }

    pub(super) fn core_config(&mut self, cmd: &nci::CoreGetConfigCommand) -> Result<()> {
        info!("[{}] CORE_GET_CONFIG_CMD", self.id);

        let results: Vec<_> = cmd
            .parameters()
            .iter()
            .map(|id| {
                info!("         ID: {id:?}");
                (*id, self.state.config_parameters.get(*id).ok())
            })
            .collect();
        let invalid_parameters: Vec<_> = results
            .iter()
            .filter(|(_, value)| value.is_none())
            .map(|(id, _)| nci::ConfigParameter { id: *id, value: vec![] })
            .collect();

        self.send_control(if invalid_parameters.is_empty() {
            // If the NFCC is able to respond with all requested parameters, the
            // NFCC SHALL respond with the CORE_GET_CONFIG_RSP with a Status
            // of STATUS_OK.
            nci::CoreGetConfigResponse {
                status: nci::Status::Ok,
                parameters: results
                    .into_iter()
                    .filter_map(|(id, value)| value.map(|value| nci::ConfigParameter { id, value }))
                    .collect(),
            }
        } else {
            // If the DH tries to retrieve any parameter(s) that are not available
            // in the NFCC, the NFCC SHALL respond with a CORE_GET_CONFIG_RSP with
            // a Status field of STATUS_INVALID_PARAM, containing each unavailable
            // Parameter ID with a Parameter Len field of value zero.
            nci::CoreGetConfigResponse {
                status: nci::Status::InvalidParam,
                parameters: invalid_parameters,
            }
        })?;

        Ok(())
    }

    pub(super) fn core_conn_create(&mut self, cmd: &nci::CoreConnCreateCommand) -> Result<()> {
        info!("[{}] CORE_CONN_CREATE_CMD", self.id);

        let result: std::result::Result<u8, nci::Status> = (|| {
            // Retrieve an unused connection ID for the logical connection.
            let conn_id = {
                (0..MAX_LOGICAL_CONNECTIONS)
                    .find(|&conn_id| {
                        self.state
                            .logical_connections
                            .get(usize::from(conn_id))
                            .is_some_and(Option::is_none)
                    })
                    .ok_or(nci::Status::Rejected)?
            };

            // Check that the selected destination type is supported and validate
            // the destination specific parameters.
            let logical_connection = match cmd.destination_type() {
                // If the value of Destination Type is that of a Remote NFC
                // Endpoint (0x02), then only the Destination-specific Parameter
                // with Type 0x00 or proprietary parameters (as defined in Table 16)
                // SHALL be present.
                nci::DestinationType::RemoteNfcEndpoint => {
                    let mut rf_discovery_id: Option<u8> = None;
                    let mut rf_protocol_type: Option<nci::RfProtocolType> = None;

                    for parameter in cmd.parameters() {
                        match parameter.id {
                            nci::DestinationSpecificParameterId::RfDiscovery => {
                                rf_discovery_id = parameter.value.first().copied();
                                rf_protocol_type = parameter
                                    .value
                                    .get(1)
                                    .and_then(|t| nci::RfProtocolType::try_from(*t).ok());
                            }
                            nci::DestinationSpecificParameterId::Nfcee => {
                                return Err(nci::Status::Rejected);
                            }
                        }
                    }

                    LogicalConnection::RemoteNfcEndpoint {
                        rf_discovery_id: rf_discovery_id.ok_or(nci::Status::Rejected)?,
                        rf_protocol_type: rf_protocol_type.ok_or(nci::Status::Rejected)?,
                    }
                }
                nci::DestinationType::NfccLoopback | nci::DestinationType::Nfcee => {
                    return Err(nci::Status::Rejected);
                }
            };

            // The combination of Destination Type and Destination Specific
            // Parameters SHALL uniquely identify a single destination for the
            // Logical Connection.
            if self
                .state
                .logical_connections
                .iter()
                .any(|c| c.as_ref() == Some(&logical_connection))
            {
                return Err(nci::Status::Rejected);
            }

            // Create the connection.
            *self
                .state
                .logical_connections
                .get_mut(usize::from(conn_id))
                .ok_or(nci::Status::Rejected)? = Some(logical_connection);

            Ok(conn_id)
        })();

        self.send_control(match result {
            Ok(conn_id) => nci::CoreConnCreateResponse {
                status: nci::Status::Ok,
                max_data_packet_payload_size: MAX_DATA_PACKET_PAYLOAD_SIZE,
                initial_number_of_credits: 0xff,
                conn_id: nci::ConnId::from_dynamic(conn_id),
            },
            Err(status) => nci::CoreConnCreateResponse {
                status,
                max_data_packet_payload_size: 0,
                initial_number_of_credits: 0xff,
                conn_id: nci::ConnId::StaticRf,
            },
        })?;

        Ok(())
    }

    pub(super) fn core_conn_close(&mut self, cmd: &nci::CoreConnCloseCommand) -> Result<()> {
        info!("[{}] CORE_CONN_CLOSE_CMD", self.id);

        let conn_id = match cmd.conn_id() {
            nci::ConnId::StaticRf | nci::ConnId::StaticHci => {
                warn!("[{}] core_conn_close called with static conn_id", self.id);
                self.send_control(nci::CoreConnCloseResponse { status: nci::Status::Rejected })?;
                return Ok(());
            }
            nci::ConnId::Dynamic(id) => nci::ConnId::to_dynamic(id),
        };

        let status = match self.state.logical_connections.get_mut(usize::from(conn_id)) {
            Some(connection @ Some(_)) => {
                // When it receives a CORE_CONN_CLOSE_CMD for an existing connection, the NFCC SHALL
                // accept the connection closure request by sending a CORE_CONN_CLOSE_RSP with a Status of
                // STATUS_OK, and the Logical Connection is closed.
                *connection = None;
                nci::Status::Ok
            }
            _ => {
                // If there is no connection associated to the Conn ID in the CORE_CONN_CLOSE_CMD, the
                // NFCC SHALL reject the connection closure request by sending a CORE_CONN_CLOSE_RSP
                // with a Status of STATUS_REJECTED.
                nci::Status::Rejected
            }
        };

        if status == nci::Status::Ok {
            self.state.clear_data_segments(cmd.conn_id());
        }

        self.send_control(nci::CoreConnCloseResponse { status })?;

        Ok(())
    }

    pub(super) fn core_set_power_sub_state(
        &mut self,
        cmd: &nci::CoreSetPowerSubStateCommand,
    ) -> Result<()> {
        info!("[{}] CORE_SET_POWER_SUB_STATE_CMD", self.id);
        info!("         State: {:?}", cmd.power_state());

        self.state.power_sub_state = cmd.power_state();
        self.send_control(nci::CoreSetPowerSubStateResponse { status: nci::Status::Ok })?;

        Ok(())
    }
}
