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

use crate::crc;
use crate::packets::{nci, rf};
use log::{info, warn};
use pdl_runtime::Packet;
use std::time::{Duration, Instant};

use super::core::{MAX_DATA_PACKET_PAYLOAD_SIZE, MAX_ROUTING_TABLE_SIZE};
use super::{Controller, Error, POLL_INTERVAL, Result, RfMode, RfPollResponse, RfState, State};

/// NFCEE ID of the DH in a Listen Mode Routing Table entry.
pub(super) const DH_ROUTE: u8 = 0x00;

/// Time that Casimir waits for poll responses after sending a poll command.
pub(super) const POLL_RESPONSE_TIMEOUT: Duration = Duration::from_millis(200);

impl State {
    /// Returns the NFCEE ID that a SELECT command for `aid` received over
    /// ISO-DEP is routed to, or `None` if the command cannot be routed.
    ///
    /// [NCI] 6.3.2 The AID based entries are tried first, then the protocol
    /// based entry for ISO-DEP. An entry that does not apply to the current
    /// power state is skipped, unless it blocks routing in that case.
    pub(super) fn resolve_aid_route(&self, aid: &[u8]) -> Option<u8> {
        use nci::ListenModeRoutingEntryType::{AidBasedRouting, ProtocolBasedRouting};

        // The value of an entry is the route, the supported power states, and
        // the AID or protocol to match.
        let entries = |r#type| {
            self.listen_routing_table.iter().filter(move |entry| entry.r#type == r#type).filter_map(
                |entry| match entry.value.as_slice() {
                    [route, power_states, value @ ..] => {
                        Some((entry, *route, *power_states, value))
                    }
                    _ => None,
                },
            )
        };

        // Prefer an exact match, then the longest entry that is a prefix of
        // the selected AID, then an entry that the selected AID is a prefix of.
        // An entry with an empty AID is the default route for all AIDs.
        let mut aid_entries: Vec<_> = entries(AidBasedRouting)
            .filter_map(|candidate| {
                let (entry, .., entry_aid) = candidate;
                let enabled = |flag| flag == nci::FeatureFlag::Enabled;
                let rank = if entry_aid == aid {
                    (3, 0)
                } else if !entry_aid.is_empty()
                    && aid.starts_with(entry_aid)
                    && enabled(entry.match_longer_aids)
                {
                    (2, entry_aid.len())
                } else if !aid.is_empty()
                    && entry_aid.starts_with(aid)
                    && enabled(entry.match_shorter_aids)
                {
                    (1, 0)
                } else if entry_aid.is_empty() {
                    (0, 0)
                } else {
                    return None;
                };
                Some((rank, candidate))
            })
            .collect();
        aid_entries.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));

        let iso_dep = [u8::from(nci::RfProtocolType::IsoDep)];
        let protocol_entries =
            entries(ProtocolBasedRouting).filter(|(.., value)| *value == iso_dep);

        // [NCI] Table 56: Value Field for Power State.
        let power_state = match self.power_sub_state {
            nci::PowerState::SwitchedOnState => 0x01,
            nci::PowerState::SwitchedOnSubstate1 => 0x08,
            nci::PowerState::SwitchedOnSubstate2 => 0x10,
            nci::PowerState::SwitchedOnSubstate3 => 0x20,
        };

        for (entry, route, power_states, _) in
            aid_entries.into_iter().map(|(_, candidate)| candidate).chain(protocol_entries)
        {
            if power_states & power_state != 0 {
                return Some(route);
            }
            if entry.routing_blocked_for_unsupported_power_modes == nci::FeatureFlag::Enabled {
                return None;
            }
        }
        None
    }

    /// Craft the NFCID1 used by this instance in NFC-A poll responses.
    /// Returns a dynamically generated NFCID1 (4 byte long and starts with 08h).
    pub(super) fn nfcid1(&self) -> Vec<u8> {
        let la_nfcid1 = self.config_parameters.la_nfcid1();
        if la_nfcid1.len() == 4 && la_nfcid1.first() == Some(&0x08) {
            vec![0x08, 186, 7, 99] // TODO(hchataing) pseudo random
        } else {
            la_nfcid1.to_vec()
        }
    }

    /// Select the interface to be preferably used for the selected protocol.
    pub(super) fn select_interface(
        &self,
        mode: RfMode,
        rf_protocol: nci::RfProtocolType,
    ) -> nci::RfInterfaceType {
        for config in &self.discover_map {
            match (mode, config.mode.poll_mode, config.mode.listen_mode) {
                _ if config.rf_protocol != rf_protocol => (),
                (RfMode::Poll, nci::FeatureFlag::Enabled, _)
                | (RfMode::Listen, _, nci::FeatureFlag::Enabled) => return config.rf_interface,
                _ => (),
            }
        }

        // [NCI] 6.2 RF Interface Mapping Configuration
        //
        // The NFCC SHALL set the default mapping of RF Interface to RF Protocols /
        // Modes to the following values:
        //
        // • If the NFCC supports the ISO-DEP RF interface, the NFCC SHALL map the
        //   ISO-DEP RF Protocol to the ISO-DEP RF Interface for Poll Mode and
        //   Listen Mode.
        // • If the NFCC supports the NFC-DEP RF interface, the NFCC SHALL map the
        //   NFC-DEP RF Protocol to the NFC-DEP RF Interface for Poll Mode and
        //   Listen Mode.
        // • If the NFCC supports the NDEF RF interface, the NFCC SHALL map the
        //   NDEF RF Protocol to the NDEF RF Interface for Poll Mode.
        // • Otherwise, the NFCC SHALL map to the Frame RF Interface by default
        match rf_protocol {
            nci::RfProtocolType::IsoDep => nci::RfInterfaceType::IsoDep,
            nci::RfProtocolType::NfcDep => nci::RfInterfaceType::NfcDep,
            nci::RfProtocolType::Ndef if mode == RfMode::Poll => nci::RfInterfaceType::Ndef,
            _ => nci::RfInterfaceType::Frame,
        }
    }

    /// Insert a poll response into the discovery list.
    /// The response is updated if the device was already discovered,
    /// ensuring a single physical peer is not treated as multiple distinct targets.
    pub(super) fn add_poll_response(&mut self, poll_response: RfPollResponse) {
        if let Some(existing) = self.rf_poll_responses.iter_mut().find(|r| r.id == poll_response.id)
        {
            *existing = poll_response;
        } else {
            self.rf_poll_responses.push(poll_response);
        }
    }
}

impl Controller {
    pub(super) fn rf_discover_map(&mut self, cmd: &nci::RfDiscoverMapCommand) -> Result<()> {
        info!("[{}] RF_DISCOVER_MAP_CMD", self.id);

        self.state.discover_map.clone_from(cmd.mapping_configurations());
        self.send_control(nci::RfDiscoverMapResponse { status: nci::Status::Ok })?;

        Ok(())
    }

    pub(super) fn rf_set_listen_mode_routing(
        &mut self,
        cmd: &nci::RfSetListenModeRoutingCommand,
    ) -> Result<()> {
        info!("[{}] RF_SET_LISTEN_MODE_ROUTING_CMD", self.id);

        // [NCI] 6.3.2 The routing table can be sent in several commands; it
        // replaces the current table when the last command is received.
        // Reject configurations exceeding Max Routing Table Size or the
        // 8-bit entry count of RF_GET_LISTEN_MODE_ROUTING_RSP and clear
        // both tables as required on configuration failure.
        let entry_count =
            self.state.pending_listen_routing_table.len() + cmd.routing_entries().len();
        let table_size: usize = self
            .state
            .pending_listen_routing_table
            .iter()
            .chain(cmd.routing_entries())
            .map(|entry| 2 + entry.value.len())
            .sum();
        if entry_count > usize::from(u8::MAX) || table_size > usize::from(MAX_ROUTING_TABLE_SIZE) {
            warn!(
                "[{}] listen mode routing table exceeds limits ({table_size} bytes, {entry_count} entries)",
                self.id
            );
            self.state.pending_listen_routing_table.clear();
            self.state.listen_routing_table.clear();
            self.send_control(nci::RfSetListenModeRoutingResponse { status: nci::Status::Failed })?;
            return Ok(());
        }

        self.state.pending_listen_routing_table.extend_from_slice(cmd.routing_entries());
        if cmd.more_to_follow() == 0 {
            self.state.listen_routing_table =
                std::mem::take(&mut self.state.pending_listen_routing_table);
        }

        self.send_control(nci::RfSetListenModeRoutingResponse { status: nci::Status::Ok })?;

        Ok(())
    }

    pub(super) fn rf_listen_mode_routing(
        &mut self,
        _cmd: nci::RfGetListenModeRoutingCommand,
    ) -> Result<()> {
        info!("[{}] RF_GET_LISTEN_MODE_ROUTING_CMD", self.id);

        self.send_control(nci::RfGetListenModeRoutingResponse {
            status: nci::Status::Ok,
            more_to_follow: 0,
            routing_entries: self.state.listen_routing_table.clone(),
        })?;

        Ok(())
    }

    pub(super) fn rf_discover(&mut self, cmd: &nci::RfDiscoverCommand, now: Instant) -> Result<()> {
        info!("[{}] RF_DISCOVER_CMD", self.id);
        for config in cmd.configurations() {
            info!("         TechMode: {:?}", config.technology_and_mode);
        }

        if self.state.rf_state != RfState::Idle && self.state.rf_state != RfState::Discovery {
            warn!("[{}] rf_discover received in {:?} state", self.id, self.state.rf_state);
            self.send_control(nci::RfDiscoverResponse { status: nci::Status::SemanticError })?;
            return Ok(());
        }

        self.state.discover_configuration.clone_from(cmd.configurations());
        let has_poll = self.has_poll_configuration();
        let has_listen = self.state.discover_configuration.iter().any(|c| {
            matches!(
                c.technology_and_mode,
                nci::RfTechnologyAndMode::NfcAPassiveListenMode
                    | nci::RfTechnologyAndMode::NfcBPassiveListenMode
                    | nci::RfTechnologyAndMode::NfcFPassiveListenMode
            )
        });
        if has_poll && !has_listen {
            self.state.passive_observe_mode = 0;
        }
        self.enter_discovery(now);

        self.send_control(nci::RfDiscoverResponse { status: nci::Status::Ok })?;

        Ok(())
    }

    pub(super) fn rf_discover_select(
        &mut self,
        cmd: &nci::RfDiscoverSelectCommand,
        now: Instant,
    ) -> Result<()> {
        info!("[{}] RF_DISCOVER_SELECT_CMD", self.id);
        info!("         DiscoveryID: {:?}", cmd.rf_discovery_id());
        info!("         Protocol: {:?}", cmd.rf_protocol());
        info!("         Interface: {:?}", cmd.rf_interface());

        if self.state.rf_state != RfState::WaitForHostSelect
            && self.state.rf_state != RfState::Discovery
        {
            warn!("[{}] rf_discover_select received in {:?} state", self.id, self.state.rf_state);
            self.send_control(nci::RfDiscoverSelectResponse {
                status: nci::Status::SemanticError,
            })?;
            return Ok(());
        }

        let rf_discovery_id = match cmd.rf_discovery_id() {
            nci::RfDiscoveryId::Rfu(_) => {
                warn!("[{}] rf_discover_select with RFU id", self.id);
                self.send_control(nci::RfDiscoverSelectResponse { status: nci::Status::Rejected })?;
                return Ok(());
            }
            nci::RfDiscoveryId::Id(id) => {
                let idx = nci::RfDiscoveryId::to_index(id);
                if idx < self.state.rf_poll_responses.len() {
                    idx
                } else {
                    warn!("[{}] rf_discover_select with invalid id", self.id);
                    self.send_control(nci::RfDiscoverSelectResponse {
                        status: nci::Status::Rejected,
                    })?;
                    return Ok(());
                }
            }
        };

        self.send_control(nci::RfDiscoverSelectResponse { status: nci::Status::Ok })?;

        // Send RF select command to the peer to activate the device.
        // The command has varying parameters based on the activated protocol.
        self.activate_poll_interface(rf_discovery_id, cmd.rf_protocol(), cmd.rf_interface(), now)?;

        Ok(())
    }

    pub(super) fn rf_deactivate(
        &mut self,
        cmd: &nci::RfDeactivateCommand,
        now: Instant,
    ) -> Result<()> {
        use nci::DeactivationType::{Discovery, IdleMode, SleepAfMode, SleepMode};

        info!("[{}] RF_DEACTIVATE_CMD", self.id);
        info!("         Type: {:?}", cmd.deactivation_type());

        let (status, mut next_state) = match (self.state.rf_state, cmd.deactivation_type()) {
            (RfState::Idle, _) => (nci::Status::SemanticError, RfState::Idle),
            (
                RfState::Discovery
                | RfState::PollActive { .. }
                | RfState::ListenSleep { .. }
                | RfState::ListenActive { .. }
                | RfState::WaitForHostSelect
                | RfState::WaitForSelectResponse { .. },
                IdleMode,
            ) => (nci::Status::Ok, RfState::Idle),
            (RfState::Discovery, _) => (nci::Status::SemanticError, RfState::Discovery),
            (RfState::PollActive { .. }, SleepMode | SleepAfMode) => {
                (nci::Status::Ok, RfState::WaitForHostSelect)
            }
            (RfState::PollActive { .. } | RfState::ListenActive { .. }, Discovery) => {
                (nci::Status::Ok, RfState::Discovery)
            }
            (RfState::ListenActive { id, .. }, SleepMode | SleepAfMode) => {
                (nci::Status::Ok, RfState::ListenSleep { id })
            }
            (RfState::WaitForHostSelect, _) => {
                (nci::Status::SemanticError, RfState::WaitForHostSelect)
            }
            (RfState::ListenSleep { .. } | RfState::WaitForSelectResponse { .. }, _) => {
                (nci::Status::SemanticError, self.state.rf_state)
            }
        };

        // Update the state now to prevent interface activation from
        // completing if a remote device is being selected.
        (next_state, self.state.rf_state) = (self.state.rf_state, next_state);
        self.state.clear_data_segments(nci::ConnId::StaticRf);
        if status == nci::Status::Ok {
            if self.state.rf_state == RfState::Discovery {
                self.enter_discovery(now + POLL_INTERVAL);
            } else {
                self.clear_discovery_timers();
            }
        }

        self.send_control(nci::RfDeactivateResponse { status })?;

        // Deactivate the active RF interface if applicable
        // (next_state is the previous state in this context).
        match next_state {
            RfState::PollActive { .. } | RfState::ListenActive { .. } => {
                info!("[{}] RF_DEACTIVATE_NTF", self.id);
                info!("         Type: {:?}", cmd.deactivation_type());
                info!("         Reason: DH_Request");
                self.sync_field_on_deactivate(now)?;
                self.send_control(nci::RfDeactivateNotification {
                    deactivation_type: cmd.deactivation_type(),
                    deactivation_reason: nci::DeactivationReason::DhRequest,
                })?;
            }
            state if state.has_inactivity_watchdog() && self.state.rf_state == RfState::Idle => {
                self.sync_field_on_deactivate(now)?;
            }
            _ => (),
        }

        // Deselect the remote device if applicable.
        match next_state {
            RfState::PollActive { id, rf_protocol, rf_technology, .. }
            | RfState::WaitForSelectResponse { id, rf_protocol, rf_technology, .. } => self
                .send_rf(rf::DeactivateNotification {
                    receiver: id,
                    protocol: rf_protocol,
                    technology: rf_technology,
                    bitrate: rf::BitRate::BitRate106KbitS,
                    power_level: 255,
                    sender: self.id,
                    type_: cmd.deactivation_type().into(),
                    reason: rf::DeactivateReason::EndpointRequest,
                })?,
            _ => (),
        }

        Ok(())
    }

    /// Synchronizes remote RF field status and the inactivity watchdog after
    /// transitioning out of an active or watchdog-governed RF state.
    fn sync_field_on_deactivate(&mut self, now: Instant) -> Result<()> {
        if matches!(self.state.rf_state, RfState::ListenSleep { .. }) {
            self.state.last_rf_received_time = Some(now);
        } else {
            self.field_info(rf::FieldStatus::FieldOff, 255, now)?;
        }
        Ok(())
    }

    pub(super) fn field_info(
        &mut self,
        field_status: rf::FieldStatus,
        power_level: u8,
        now: Instant,
    ) -> Result<()> {
        if self.state.remote_field_status != field_status {
            if self.state.config_parameters.rf_field_info() != 0 {
                self.send_control(nci::RfFieldInfoNotification {
                    rf_field_status: match field_status {
                        rf::FieldStatus::FieldOn => nci::RfFieldStatus::FieldDetected,
                        rf::FieldStatus::FieldOff => nci::RfFieldStatus::NoFieldDetected,
                    },
                })?;
            }
            if self.state.passive_observe_mode != u8::from(nci::PassiveObserveMode::Disable) {
                self.send_control(nci::AndroidPollingLoopNotification {
                    polling_frames: vec![nci::PollingFrame {
                        frame_type: nci::PollingFrameType::RemoteField,
                        flags: nci::PollingFrameFlags { format: nci::PollingFrameFormat::Short },
                        timestamp: self.state.polling_frame_timestamp(now),
                        gain: power_level,
                        payload: vec![field_status.into()],
                    }],
                })?;
            }
            self.state.remote_field_status = field_status;
        }
        if !self.state.rf_state.has_inactivity_watchdog() {
            self.state.last_rf_received_time = match field_status {
                rf::FieldStatus::FieldOn => Some(now),
                rf::FieldStatus::FieldOff => None,
            };
        }
        Ok(())
    }

    fn poll_command(&mut self, cmd: &rf::PollCommand, now: Instant) -> Result<()> {
        if matches!(
            self.state.rf_state,
            RfState::PollActive { .. }
                | RfState::ListenActive { .. }
                | RfState::WaitForSelectResponse { .. }
                | RfState::WaitForHostSelect
        ) {
            return Ok(());
        }

        if self.state.rf_state != RfState::Discovery {
            return Ok(());
        }
        let technology = cmd.technology();

        // Synthesize RF Field Activation immediately when incoming carrier power is detected
        self.field_info(rf::FieldStatus::FieldOn, cmd.power_level(), now)?;

        // Android proprietary extension for polling frame notifications.
        // The NFCC should send the NCI_ANDROID_POLLING_FRAME_NTF to the Host
        // after each polling loop frame
        // This notification is independent of whether Passive Observe Mode is
        // active or not. When Passive Observe Mode is active, the NFCC
        // should always send this notification before proceeding with the
        // transaction.

        let data = cmd.payload();
        let format = cmd.format();

        let (crc_valid, data) = match technology {
            // If frame longer than 2 bytes has valid CRC
            // cut it (2 last bytes) out of result
            rf::Technology::NfcA | rf::Technology::NfcB
                if data.len() > 2
                    && format == rf::PollingFrameFormat::Long
                    && crc::verify_crc(technology, data).is_ok() =>
            {
                (
                    true,
                    data.split_last_chunk::<2>()
                        .map_or_else(Vec::new, |(payload, _)| payload.to_vec()),
                )
            }
            // If length of data is less than 2 bytes,
            // or the last byte does not contain 8 bits, there can be no CRC
            // Frames without or with invalid CRC are returned in full
            _ => (false, data.to_vec()),
        };

        if self.state.passive_observe_mode != u8::from(nci::PassiveObserveMode::Disable) {
            if self.has_exit_frame(&data, technology)
                || (technology == rf::Technology::NfcA && (data == [0x52] || data == [0x26]))
            {
                let exit_frame_type = match technology {
                    rf::Technology::NfcA => 0x00,
                    rf::Technology::NfcB => 0x01,
                    _ => return Err(Error::UnsupportedExitFrameTechnology(technology)),
                };
                self.state.last_observe_mode_state = Some(self.state.passive_observe_mode);
                self.state.passive_observe_mode = u8::from(nci::PassiveObserveMode::Disable);
                self.state.exit_frame_start_time = Some(now);
                self.sync_poll_timers(now + POLL_INTERVAL);

                self.send_control(nci::PassiveObserverSuspendedNotification {
                    exit_frame_type,
                    payload: data.clone(),
                })?;
            }

            self.send_control(nci::AndroidPollingLoopNotification {
                polling_frames: vec![nci::PollingFrame {
                    frame_type: match technology {
                        rf::Technology::NfcA => {
                            // WUPA/REQA
                            // Musn't have CRC
                            if !crc_valid
                                // have short format (7 bits in last byte)
                                && format == rf::PollingFrameFormat::Short
                                && matches!(data.as_slice(), [0x52 | 0x26])
                            {
                                nci::PollingFrameType::Reqa
                            } else {
                                // Other are considered as polling loop annotations
                                nci::PollingFrameType::Unknown
                            }
                        }
                        rf::Technology::NfcB => {
                            // REQB/WUPB
                            // Must have valid CRC
                            if crc_valid
                                // have long format (8 bits in last byte)
                                && format == rf::PollingFrameFormat::Long
                                // 3 bytes long (APf, AFI and PARAM)
                                && data.len() == 3
                                // start with 0x05 (APf)
                                && data.first() == Some(&0x05)
                            {
                                nci::PollingFrameType::Reqb
                            } else {
                                // Other are considered as polling loop annotations
                                nci::PollingFrameType::Unknown
                            }
                        }
                        // Type F frames cannot serve as polling loop annotations
                        rf::Technology::NfcF => nci::PollingFrameType::Reqf,
                        // Type V frames cannot serve as polling loop annotations
                        rf::Technology::NfcV => nci::PollingFrameType::Reqv,
                        rf::Technology::Raw => nci::PollingFrameType::Unknown,
                    },
                    // NCI_ANDROID_POLLING_FRAME_NTF Flags
                    // b0: 0 - short frame; 1 - long frame
                    flags: nci::PollingFrameFlags {
                        format: match format {
                            rf::PollingFrameFormat::Long => nci::PollingFrameFormat::Long,
                            rf::PollingFrameFormat::Short => nci::PollingFrameFormat::Short,
                        },
                    },
                    timestamp: self.state.polling_frame_timestamp(now),
                    gain: cmd.power_level(),
                    payload: data,
                }],
            })?;
        }

        // When the Passive Observe Mode is active, the NFCC shall not respond
        // to any poll requests during the polling loop in Listen Mode, until
        // explicitly authorized by the Host.
        let mask: u8 = match technology {
            rf::Technology::NfcA => nci::TechnologyMask::NfcA.into(),
            rf::Technology::NfcB => nci::TechnologyMask::NfcB.into(),
            rf::Technology::NfcF => nci::TechnologyMask::NfcF.into(),
            rf::Technology::NfcV => nci::TechnologyMask::NfcV.into(),
            rf::Technology::Raw => 0,
        };
        if self.state.passive_observe_mode & mask != 0 {
            return Ok(());
        }

        let supports_listen = self.state.discover_configuration.iter().any(|config| {
            matches!(
                (config.technology_and_mode, technology),
                (nci::RfTechnologyAndMode::NfcAPassiveListenMode, rf::Technology::NfcA)
                    | (nci::RfTechnologyAndMode::NfcBPassiveListenMode, rf::Technology::NfcB)
                    | (nci::RfTechnologyAndMode::NfcFPassiveListenMode, rf::Technology::NfcF)
            )
        });

        if !supports_listen {
            return Ok(());
        }

        // TODO(b/346715736) implement support for NFC-B technology
        if technology == rf::Technology::NfcA {
            self.send_rf(rf::NfcAPollResponse {
                protocol: rf::Protocol::Undetermined,
                receiver: cmd.sender(),
                sender: self.id,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: 255,
                nfcid1: self.state.nfcid1(),
                int_protocol: self.state.config_parameters.la_sel_info() >> 5,
                platform_config: self.state.config_parameters.la_platform_config() & 0x0f,
                bit_frame_sdd: self.state.config_parameters.la_bit_frame_sdd(),
            })?;
        }

        Ok(())
    }

    fn nfca_poll_response(&mut self, cmd: &rf::NfcAPollResponse) -> Result<()> {
        let int_protocol = cmd.int_protocol();
        let sel_res = int_protocol << 5;
        info!("[{}] nfca_poll_response()", self.id);

        if self.state.rf_state != RfState::Discovery || !self.can_poll() {
            return Ok(());
        }

        let rf_protocols = match int_protocol {
            0b00 => [rf::Protocol::T2t].iter(),
            0b01 => [rf::Protocol::IsoDep].iter(),
            0b10 => [rf::Protocol::NfcDep].iter(),
            0b11 => [rf::Protocol::NfcDep, rf::Protocol::IsoDep].iter(),
            _ => return Ok(()),
        };
        let sens_res = match cmd.nfcid1().len() {
            4 => 0x00,
            7 => 0x40,
            10 => 0x80,
            len => return Err(Error::InvalidNfcid1Length(len)),
        } | u16::from(cmd.bit_frame_sdd())
            | (u16::from(cmd.platform_config()) << 8);

        for rf_protocol in rf_protocols {
            self.state.add_poll_response(RfPollResponse {
                id: cmd.sender(),
                rf_protocol: *rf_protocol,
                rf_technology: rf::Technology::NfcA,
                rf_technology_specific_parameters: nci::NfcAPollModeTechnologySpecificParameters {
                    sens_res,
                    nfcid1: cmd.nfcid1().clone(),
                    sel_res,
                }
                .encode_to_vec()?,
            });
        }

        Ok(())
    }

    fn t4at_select_command(
        &mut self,
        cmd: &rf::IsoDepT4ATSelectCommand,
        now: Instant,
    ) -> Result<()> {
        info!("[{}] t4at_select_command()", self.id);

        let supports_listen = self.state.discover_configuration.iter().any(|config| {
            matches!(config.technology_and_mode, nci::RfTechnologyAndMode::NfcAPassiveListenMode)
        });

        if !supports_listen {
            return Ok(());
        }

        match self.state.rf_state {
            RfState::Discovery | RfState::Idle | RfState::ListenActive { .. } => (),
            RfState::ListenSleep { id } if id == cmd.sender() => (),
            // Break symmetric dual-poll collisions deterministically so the higher ID yields.
            RfState::WaitForSelectResponse { id, .. }
                if id == cmd.sender() && self.id > cmd.sender() => {}
            _ => {
                return Ok(());
            }
        }

        self.state.rf_state = RfState::ListenActive {
            id: cmd.sender(),
            rf_technology: rf::Technology::NfcA,
            rf_protocol: rf::Protocol::IsoDep,
            rf_interface: nci::RfInterfaceType::IsoDep,
        };
        self.clear_discovery_timers();
        self.state.last_rf_received_time = Some(now);
        self.state.clear_data_segments(nci::ConnId::StaticRf);
        self.field_info(rf::FieldStatus::FieldOn, cmd.power_level(), now)?;

        // [DIGITAL] 14.6.2 RATS Response (Answer To Select)
        // Construct the response from the values passed in the configuration
        // parameters. The TL byte is excluded from the response.
        let rats_response = [
            &[
                0x78, // TC(1), TB(1), TA(1) transmitted, FSCI=8
                0x80, // TA(1)
                self.state.config_parameters.li_a_rats_tb1(),
                self.state.config_parameters.li_a_rats_tc1(),
            ],
            self.state.config_parameters.li_a_hist_by(),
        ]
        .concat();

        self.send_rf(rf::IsoDepT4ATSelectResponse {
            receiver: cmd.sender(),
            sender: self.id,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: 255,
            rats_response,
        })?;

        info!("[{}] RF_INTF_ACTIVATED_NTF", self.id);
        info!("         DiscoveryID: {:?}", nci::RfDiscoveryId::from_index(0));
        info!("         Interface: ISO-DEP");
        info!("         Protocol: ISO-DEP");
        info!("         ActivationTechnology: NFC_A_PASSIVE_LISTEN");
        info!("         RATS: {}", cmd.param());

        self.send_control(nci::RfIntfActivatedNotification {
            rf_discovery_id: nci::RfDiscoveryId::from_index(0),
            rf_interface: nci::RfInterfaceType::IsoDep,
            rf_protocol: nci::RfProtocolType::IsoDep,
            activation_rf_technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
            max_data_packet_payload_size: MAX_DATA_PACKET_PAYLOAD_SIZE,
            initial_number_of_credits: 1,
            // No parameters are currently defined for NFC-A Listen Mode.
            rf_technology_specific_parameters: vec![],
            data_exchange_rf_technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
            data_exchange_transmit_bit_rate: nci::BitRate::BitRate106KbitS,
            data_exchange_receive_bit_rate: nci::BitRate::BitRate106KbitS,
            activation_parameters: nci::NfcAIsoDepListenModeActivationParameters {
                param: cmd.param(),
            }
            .encode_to_vec()?,
        })?;

        Ok(())
    }

    fn t4at_select_response(
        &mut self,
        cmd: &rf::IsoDepT4ATSelectResponse,
        now: Instant,
    ) -> Result<()> {
        info!("[{}] t4at_select_response()", self.id);

        let RfState::WaitForSelectResponse {
            id, rf_discovery_id, rf_interface, rf_protocol, ..
        } = self.state.rf_state
        else {
            return Ok(());
        };

        if cmd.sender() != id {
            return Ok(());
        }

        let Some(poll_response) = self.state.rf_poll_responses.get(rf_discovery_id) else {
            return Err(Error::InvalidRfDiscoveryId(rf_discovery_id));
        };
        let rf_technology_specific_parameters =
            poll_response.rf_technology_specific_parameters.clone();

        self.state.rf_state = RfState::PollActive {
            id,
            rf_protocol: poll_response.rf_protocol,
            rf_technology: poll_response.rf_technology,
            rf_interface,
        };
        self.state.last_rf_received_time = Some(now);
        self.state.clear_data_segments(nci::ConnId::StaticRf);

        // Save the activation parameters for the RF frame interface
        // implementation. Note: TL is not included in the RATS response
        // and needs to be added manually to the activation parameters.
        self.state.rf_activation_parameters =
            [&[u8::try_from(cmd.rats_response().len())?], cmd.rats_response().as_slice()].concat();

        info!("[{}] RF_INTF_ACTIVATED_NTF", self.id);
        info!("         DiscoveryID: {:?}", nci::RfDiscoveryId::from_index(rf_discovery_id));
        info!("         Interface: {rf_interface:?}");
        info!("         Protocol: {rf_protocol:?}");
        info!("         ActivationTechnology: NFC_A_PASSIVE_POLL");
        info!("         RATS: {:?}", cmd.rats_response());

        self.send_control(nci::RfIntfActivatedNotification {
            rf_discovery_id: nci::RfDiscoveryId::from_index(rf_discovery_id),
            rf_interface,
            rf_protocol: rf_protocol.into(),
            activation_rf_technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
            max_data_packet_payload_size: MAX_DATA_PACKET_PAYLOAD_SIZE,
            initial_number_of_credits: 1,
            rf_technology_specific_parameters,
            data_exchange_rf_technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
            data_exchange_transmit_bit_rate: nci::BitRate::BitRate106KbitS,
            data_exchange_receive_bit_rate: nci::BitRate::BitRate106KbitS,
            // TODO(hchataing) the activation parameters should be empty
            // when the RF frame interface is used, since the protocol
            // activation is managed by the DH.
            activation_parameters: nci::NfcAIsoDepPollModeActivationParameters {
                rats_response: cmd.rats_response().clone(),
            }
            .encode_to_vec()?,
        })?;

        Ok(())
    }

    fn deactivate_notification(
        &mut self,
        cmd: &rf::DeactivateNotification,
        now: Instant,
    ) -> Result<()> {
        use rf::DeactivateType::{Discovery, IdleMode, SleepAfMode, SleepMode};

        info!("[{}] deactivate_notification()", self.id);
        if self.state.rf_state == RfState::Discovery {
            self.state.rf_poll_responses.retain(|r| r.id != cmd.sender());
        }

        let mut next_state = match (self.state.rf_state, cmd.type_()) {
            (
                RfState::PollActive { id, .. }
                | RfState::ListenSleep { id }
                | RfState::ListenActive { id, .. },
                IdleMode,
            ) if id == cmd.sender() => RfState::Idle,
            (RfState::PollActive { id, .. }, SleepMode | SleepAfMode) if id == cmd.sender() => {
                RfState::WaitForHostSelect
            }
            (
                RfState::PollActive { id, .. }
                | RfState::ListenSleep { id }
                | RfState::ListenActive { id, .. },
                Discovery,
            ) if id == cmd.sender() => RfState::Discovery,
            (RfState::ListenActive { id, .. }, SleepMode | SleepAfMode) if id == cmd.sender() => {
                RfState::ListenSleep { id }
            }
            (_, _) => self.state.rf_state,
        };

        // Update the state now to prevent interface activation from
        // completing if a remote device is being selected.
        (next_state, self.state.rf_state) = (self.state.rf_state, next_state);

        // Deactivate the active RF interface if applicable.
        if next_state != self.state.rf_state {
            if self.state.rf_state == RfState::Discovery {
                self.enter_discovery(now + POLL_INTERVAL);
            } else {
                self.clear_discovery_timers();
            }
            self.state.clear_data_segments(nci::ConnId::StaticRf);
            self.sync_field_on_deactivate(now)?;
            self.send_control(nci::RfDeactivateNotification {
                deactivation_type: cmd.type_().into(),
                deactivation_reason: cmd.reason().into(),
            })?;
        }

        Ok(())
    }

    pub(super) fn receive_rf(&mut self, packet: &rf::RfPacket, now: Instant) -> Result<()> {
        use rf::RfPacketChild::{
            Data, DeactivateNotification, FieldInfo, IsoDepT4ATSelectCommand,
            IsoDepT4ATSelectResponse, NfcAPollResponse, PollCommand,
        };

        let child = match packet.specialize() {
            Ok(c) => c,
            Err(err) => {
                warn!("[{}] failed to specialize RF packet: {err}", self.id);
                return Ok(());
            }
        };

        match child {
            PollCommand(ref cmd) => self.poll_command(cmd, now),
            FieldInfo(cmd) => self.field_info(cmd.field_status(), cmd.power_level(), now),
            NfcAPollResponse(ref cmd) => self.nfca_poll_response(cmd),
            // [NCI] 5.2.2 State RFST_DISCOVERY
            // If discovered by a Remote NFC Endpoint in Listen mode, once the
            // Remote NFC Endpoint has established any underlying protocol(s) needed
            // by the configured RF Interface, the NFCC SHALL send
            // RF_INTF_ACTIVATED_NTF (Listen Mode) to the DH and the state is
            // changed to RFST_LISTEN_ACTIVE.
            IsoDepT4ATSelectCommand(ref cmd) => self.t4at_select_command(cmd, now),
            IsoDepT4ATSelectResponse(ref cmd) => self.t4at_select_response(cmd, now),
            DeactivateNotification(ref cmd) => self.deactivate_notification(cmd, now),
            Data(ref cmd) => self.data_packet(cmd, now),
            _ => Ok(()),
        }
    }

    /// Activity for activating an RF interface for a discovered device.
    ///
    /// The method send a notification when the interface is successfully
    /// activated, or when the device activation fails.
    ///
    ///  * `rf_discovery_id` - index of the discovered device
    ///  * `rf_interface` - interface to activate
    ///
    /// The RF state is changed to WaitForSelectResponse when
    /// the select command is successfully sent.
    pub(super) fn activate_poll_interface(
        &mut self,
        rf_discovery_id: usize,
        rf_protocol: nci::RfProtocolType,
        rf_interface: nci::RfInterfaceType,
        now: Instant,
    ) -> Result<()> {
        info!("[{}] activate_poll_interface({:?})", self.id, rf_interface);

        let poll_response = self
            .state
            .rf_poll_responses
            .get(rf_discovery_id)
            .ok_or(Error::InvalidRfDiscoveryId(rf_discovery_id))?;
        let rf_technology = poll_response.rf_technology;
        let receiver_id = poll_response.id;
        match (rf_protocol, rf_technology) {
            (nci::RfProtocolType::T2t, rf::Technology::NfcA) => {
                self.send_rf(rf::SelectCommand {
                    sender: self.id,
                    receiver: receiver_id,
                    technology: rf::Technology::NfcA,
                    bitrate: rf::BitRate::BitRate106KbitS,
                    power_level: 255,
                    protocol: rf::Protocol::T2t,
                })?;
            }
            (nci::RfProtocolType::IsoDep, rf::Technology::NfcA) => {
                self.send_rf(rf::IsoDepT4ATSelectCommand {
                    sender: self.id,
                    receiver: receiver_id,
                    bitrate: rf::BitRate::BitRate106KbitS,
                    power_level: 255,
                    // [DIGITAL] 14.6.1.6 The FSD supported by the
                    // Reader/Writer SHALL be FSD T4AT,MIN
                    // (set to 256 in Appendix B.6).
                    param: 0x80,
                })?;
            }
            (nci::RfProtocolType::NfcDep, rf::Technology::NfcA) => {
                self.send_rf(rf::NfcDepSelectCommand {
                    sender: self.id,
                    receiver: receiver_id,
                    bitrate: rf::BitRate::BitRate106KbitS,
                    power_level: 255,
                    technology: rf::Technology::NfcA,
                    lr: 0,
                })?;
            }
            _ => {
                return Err(Error::UnsupportedProtocolTechnology {
                    protocol: rf_protocol,
                    technology: rf_technology,
                });
            }
        }

        self.state.rf_state = RfState::WaitForSelectResponse {
            id: receiver_id,
            rf_discovery_id,
            rf_interface,
            rf_protocol: rf_protocol.into(),
            rf_technology,
        };
        self.state.last_rf_received_time = Some(now);
        self.clear_discovery_timers();
        Ok(())
    }
}
