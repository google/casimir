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

//! Implementation of the NFCC.

mod android;
mod config;
mod core;
mod data;
mod nfcee;
mod rf;

pub use config::ConfigParameters;

use ::core::time::Duration;
use core::MAX_LOGICAL_CONNECTIONS;
use log::{debug, info, warn};
use pdl_runtime::Packet;
use rf::POLL_RESPONSE_TIMEOUT;
use std::collections::VecDeque;
use std::time::Instant;

use crate::packets::{nci, rf as rf_packets};

/// Error returned by controller state transitions and packet handling.
#[derive(thiserror::Error, Debug)]
#[non_exhaustive]
pub enum Error {
    /// Failed to encode an NCI or RF packet.
    #[error(transparent)]
    Encode(#[from] pdl_runtime::EncodeError),
    /// Integer conversion overflow while encoding packet fields.
    #[error(transparent)]
    TryFromInt(#[from] std::num::TryFromIntError),
    /// Outbound NCI packet was shorter than its common header.
    #[error(transparent)]
    PacketTooShort(#[from] crate::packets::PacketTooShort),
    /// Exit frame TLV payload is empty.
    #[error("empty exit frame field_value")]
    EmptyExitFrame,
    /// NFC-A poll response carried an invalid NFCID1 length.
    #[error("received NFC-A poll response with invalid NFCID1 length: {0}")]
    InvalidNfcid1Length(usize),
    /// Unknown RF discovery slot index referenced by host or peer.
    #[error("invalid rf_discovery_id {0}")]
    InvalidRfDiscoveryId(usize),
    /// Poll response carried an unsupported RF technology.
    #[error("unsupported technology {0:?} in poll response")]
    UnsupportedPollTechnology(rf_packets::Technology),
    /// Passive observer exit frame carried an unsupported RF technology.
    #[error("unsupported technology {0:?} for passive observer exit frame")]
    UnsupportedExitFrameTechnology(rf_packets::Technology),
    /// Requested RF protocol and technology combination is unsupported.
    #[error("unsupported combination of RF protocol {protocol:?} and technology {technology:?}")]
    UnsupportedProtocolTechnology {
        /// Requested RF protocol.
        protocol: nci::RfProtocolType,
        /// Peer RF technology.
        technology: rf_packets::Technology,
    },
    /// Active RF data arrived with an unsupported protocol/interface pair.
    #[error("unsupported combination of RF protocol {protocol:?} and interface {interface:?}")]
    UnsupportedProtocolInterface {
        /// Active RF protocol.
        protocol: rf_packets::Protocol,
        /// Active RF interface.
        interface: nci::RfInterfaceType,
    },
    /// Incoming RF data packet used an unsupported technology/protocol pair.
    #[error("unsupported combination of technology and protocol")]
    UnsupportedDataProtocol,
    /// Frame RF interface received an unimplemented NFC-A raw command.
    #[error("unimplemented NFC-A raw frame command: {0:?}")]
    UnimplementedFrameCommand(Vec<u8>),
}

/// Result returned by controller operations.
pub type Result<T> = std::result::Result<T, Error>;

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
enum ReassembleError {
    #[error("mismatched NCI continuation segment header: expected {expected:?}, got {got:?}")]
    MismatchedContinuation { expected: (u8, Option<u8>), got: (u8, Option<u8>) },
    #[error("NCI packet exceeds maximum reassembled size ({length} > {max})")]
    OversizedPacket { length: usize, max: usize },
}

const POLL_INTERVAL: Duration = Duration::from_millis(200);
const RF_INACTIVITY_TIMEOUT: Duration = Duration::from_millis(5000);
const DEFAULT_EXIT_FRAME_TIMEOUT: Duration = Duration::from_millis(2000);
/// State of an NFCC logical connection with the DH.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum LogicalConnection {
    RemoteNfcEndpoint { rf_discovery_id: u8, rf_protocol_type: nci::RfProtocolType },
}

/// State of the RF Discovery of an NFCC instance.
/// The state WaitForAllDiscoveries is not represented as it is implied
/// by the discovery routine.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum RfState {
    Idle,
    Discovery,
    PollActive {
        id: u16,
        rf_interface: nci::RfInterfaceType,
        rf_technology: rf_packets::Technology,
        rf_protocol: rf_packets::Protocol,
    },
    ListenSleep {
        id: u16,
    },
    ListenActive {
        id: u16,
        rf_interface: nci::RfInterfaceType,
        rf_technology: rf_packets::Technology,
        rf_protocol: rf_packets::Protocol,
    },
    WaitForHostSelect,
    WaitForSelectResponse {
        id: u16,
        rf_discovery_id: usize,
        rf_interface: nci::RfInterfaceType,
        rf_technology: rf_packets::Technology,
        rf_protocol: rf_packets::Protocol,
    },
}

/// State of the emulated eSE (ST) NFCEE.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum NfceeState {
    Enabled,
    Disabled,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum RfMode {
    Poll,
    Listen,
}

/// Poll responses received in the context of RF discovery in active
/// Listen mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RfPollResponse {
    id: u16,
    rf_protocol: rf_packets::Protocol,
    rf_technology: rf_packets::Technology,
    rf_technology_specific_parameters: Vec<u8>,
}

/// Exit frame data received by the Set exit frame command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RfExitFrame {
    is_prefix_matching_allowed: bool,
    rf_technology: rf_packets::Technology,
    power_states: u8,
    data: Vec<u8>,
    mask: Vec<u8>,
}

const PBF_MASK: u8 = 0x10;
const CONTROL_OID_MASK: u8 = 0x3f;
const HEADER_SIZE: usize = 3;

fn segment_key(mt: nci::MessageType, [b0, b1, _]: [u8; HEADER_SIZE]) -> (u8, Option<u8>) {
    let channel = b0 & !PBF_MASK;
    match mt {
        nci::MessageType::Data => (channel, None),
        _ => (channel, Some(b1 & CONTROL_OID_MASK)),
    }
}

/// Segments buffered so far for an incomplete segmented NCI message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SegmentBuffer {
    payload: Vec<u8>,
    expected_key: Option<(u8, Option<u8>)>,
}

impl SegmentBuffer {
    fn clear(&mut self) {
        self.payload.clear();
        self.expected_key = None;
    }
}

/// Append the payload of an NCI packet segment to `segments`, validating that
/// continuation headers match the opening segment and that the reassembled
/// packet fits within `u16::MAX` bytes before allocating.
/// Returns the reassembled packet if the segment is the last segment, or `None`
/// if more segments are expected.
fn reassemble(
    segments: &mut SegmentBuffer,
    header_bytes: [u8; HEADER_SIZE],
    payload: &[u8],
    header: &nci::PacketHeader,
) -> std::result::Result<Option<Vec<u8>>, ReassembleError> {
    let key = segment_key(header.mt(), header_bytes);
    if let Some(expected) = segments.expected_key {
        if expected != key {
            segments.clear();
            return Err(ReassembleError::MismatchedContinuation { expected, got: key });
        }
    } else {
        segments.expected_key = Some(key);
    }

    let next_len = HEADER_SIZE + segments.payload.len() + payload.len();
    let max_packet_size = usize::from(u16::MAX);
    if next_len > max_packet_size {
        segments.clear();
        return Err(ReassembleError::OversizedPacket { length: next_len, max: max_packet_size });
    }

    segments.payload.extend_from_slice(payload);
    match header.pbf() {
        nci::PacketBoundaryFlag::Incomplete => Ok(None),
        nci::PacketBoundaryFlag::CompleteOrFinal => {
            let packet = [header_bytes.as_slice(), &segments.payload].concat();
            segments.clear();
            Ok(Some(packet))
        }
    }
}

/// Discovery polling timer state.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum PollTimer {
    /// No discovery poll timer is scheduled.
    #[default]
    Idle,
    /// Waiting until `Instant` to emit the next poll commands.
    NextPollAt(Instant),
    /// Waiting until `deadline` to evaluate responses for a poll cycle started at `started_at`.
    AwaitingResponses { started_at: Instant, deadline: Instant },
}

/// State of an NFCC instance.
#[allow(missing_docs)]
pub struct State {
    pub config_parameters: ConfigParameters,
    pub logical_connections: [Option<LogicalConnection>; MAX_LOGICAL_CONNECTIONS as usize],
    pub discover_configuration: Vec<nci::DiscoverConfiguration>,
    pub discover_map: Vec<nci::MappingConfiguration>,
    pub nfcee_state: NfceeState,
    pub rf_state: RfState,
    pub rf_poll_responses: Vec<RfPollResponse>,
    pub rf_activation_parameters: Vec<u8>,
    // TODO(johnrjohn) Use bitflags here
    pub passive_observe_mode: u8,
    pub last_observe_mode_state: Option<u8>,
    pub start_time: std::time::Instant,
    pub remote_field_status: rf_packets::FieldStatus,
    pub last_rf_received_time: Option<std::time::Instant>,
    pub exit_frame_timeout: Duration,
    pub exit_frame_start_time: Option<std::time::Instant>,
    pub exit_frames: Vec<RfExitFrame>,
    /// Payload of the segments received so far for an incomplete
    /// Control Message.
    pub command_segments: SegmentBuffer,
    /// Payload of the segments received so far for an incomplete
    /// Data Message, indexed by Conn ID.
    pub data_segments: [SegmentBuffer; 16],
    /// Listen Mode Routing Table configured by the DH.
    pub listen_routing_table: Vec<nci::ListenModeRoutingEntry>,
    /// Entries of a Listen Mode Routing Table that the DH is still sending.
    pub pending_listen_routing_table: Vec<nci::ListenModeRoutingEntry>,
    /// Power sub-state configured by CORE_SET_POWER_SUB_STATE_CMD.
    pub power_sub_state: nci::PowerState,
    /// Discovery polling schedule.
    pub poll_timer: PollTimer,
}

impl State {
    /// Segments received so far for an incomplete Data Message on the
    /// selected Logical Connection.
    fn data_segments(&mut self, conn_id: nci::ConnId) -> Option<&mut SegmentBuffer> {
        self.data_segments.get_mut(usize::from(u8::from(conn_id)))
    }

    /// Clear any buffered incomplete Data Message segments for `conn_id`.
    pub(super) fn clear_data_segments(&mut self, conn_id: nci::ConnId) {
        if let Some(segments) = self.data_segments(conn_id) {
            segments.clear();
        }
    }
}

struct DrainQueue<'a, T>(&'a mut VecDeque<T>);

impl<T> Iterator for DrainQueue<'_, T> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.pop_front()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.0.len();
        (len, Some(len))
    }
}

impl<T> ExactSizeIterator for DrainQueue<'_, T> {}

/// State of an NFCC instance.
pub struct Controller {
    id: u16,
    tx_nci: VecDeque<Vec<u8>>,
    tx_rf: VecDeque<rf_packets::RfPacket>,
    state: State,
}

impl Controller {
    /// Create a new NFCC instance with default configuration.
    pub fn new(id: u16, now: Instant) -> Controller {
        Controller {
            id,
            tx_nci: VecDeque::new(),
            tx_rf: VecDeque::new(),
            state: State {
                config_parameters: ConfigParameters::default(),
                logical_connections: [None; MAX_LOGICAL_CONNECTIONS as usize],
                discover_map: vec![],
                discover_configuration: vec![],
                nfcee_state: NfceeState::Disabled,
                rf_state: RfState::Idle,
                rf_poll_responses: vec![],
                rf_activation_parameters: vec![],
                passive_observe_mode: nci::PassiveObserveMode::Disable.into(),
                last_observe_mode_state: None,
                start_time: now,
                remote_field_status: rf_packets::FieldStatus::FieldOff,
                last_rf_received_time: None,
                exit_frame_timeout: Duration::from_millis(0),
                exit_frame_start_time: None,
                exit_frames: vec![],
                command_segments: SegmentBuffer::default(),
                data_segments: Default::default(),
                listen_routing_table: vec![],
                pending_listen_routing_table: vec![],
                power_sub_state: nci::PowerState::SwitchedOnState,
                poll_timer: PollTimer::Idle,
            },
        }
    }

    fn has_poll_configuration(&self) -> bool {
        self.state.discover_configuration.iter().any(|c| {
            matches!(
                c.technology_and_mode,
                nci::RfTechnologyAndMode::NfcAPassivePollMode
                    | nci::RfTechnologyAndMode::NfcBPassivePollMode
                    | nci::RfTechnologyAndMode::NfcFPassivePollMode
                    | nci::RfTechnologyAndMode::NfcVPassivePollMode
            )
        })
    }

    fn clear_discovery_timers(&mut self) {
        self.state.poll_timer = PollTimer::Idle;
    }

    fn sync_observe_mode_timers(&mut self, poll_at: Instant) {
        if self.state.passive_observe_mode != 0 {
            self.clear_discovery_timers();
        } else if self.state.rf_state == RfState::Discovery
            && self.state.poll_timer == PollTimer::Idle
            && self.has_poll_configuration()
        {
            self.state.poll_timer = PollTimer::NextPollAt(poll_at);
        }
    }

    fn enter_discovery(&mut self, poll_at: Instant) {
        self.state.rf_state = RfState::Discovery;
        self.state.poll_timer =
            if self.state.passive_observe_mode == 0 && self.has_poll_configuration() {
                PollTimer::NextPollAt(poll_at)
            } else {
                PollTimer::Idle
            };
    }

    fn send_nci_packet(&mut self, packet: &[u8]) -> Result<()> {
        self.tx_nci.extend(nci::segment(packet)?);
        Ok(())
    }

    fn send_control(
        &mut self,
        packet: impl TryInto<nci::ControlPacket, Error = pdl_runtime::EncodeError>,
    ) -> Result<()> {
        self.send_nci_packet(&packet.try_into()?.encode_to_vec()?)
    }

    fn send_data(&mut self, packet: impl Into<nci::DataPacket>) -> Result<()> {
        self.send_nci_packet(&packet.into().encode_to_vec()?)
    }

    fn send_rf(
        &mut self,
        packet: impl TryInto<rf_packets::RfPacket, Error = pdl_runtime::EncodeError>,
    ) -> Result<()> {
        self.tx_rf.push_back(packet.try_into()?);
        Ok(())
    }

    /// Drains queued outbound NCI packet segments for the Device Host.
    ///
    /// Safe to drop early: unconsumed segments remain queued.
    pub fn drain_nci(&mut self) -> impl ExactSizeIterator<Item = Vec<u8>> + '_ {
        DrainQueue(&mut self.tx_nci)
    }

    /// Drains queued outbound RF packets for peer devices.
    ///
    /// Safe to drop early: unconsumed packets remain queued.
    pub fn drain_rf(&mut self) -> impl ExactSizeIterator<Item = rf_packets::RfPacket> + '_ {
        DrainQueue(&mut self.tx_rf)
    }

    fn receive_command(&mut self, packet: &nci::ControlPacket, now: Instant) -> Result<()> {
        use nci::AndroidPacketChild::{
            AndroidGetCapsCommand, AndroidPassiveObserveModeCommand,
            AndroidQueryPassiveObserveModeCommand, AndroidSetPassiveObserverExitFrameCommand,
            AndroidSetPassiveObserverTechCommand,
        };
        use nci::ControlPacketChild::{CorePacket, NfceePacket, ProprietaryPacket, RfPacket};
        use nci::CorePacketChild::{
            CoreConnCloseCommand, CoreConnCreateCommand, CoreGetConfigCommand, CoreInitCommand,
            CoreResetCommand, CoreSetConfigCommand, CoreSetPowerSubStateCommand,
        };
        use nci::NfceePacketChild::{NfceeDiscoverCommand, NfceeModeSetCommand};
        use nci::ProprietaryPacketChild::AndroidPacket;
        use nci::RfPacketChild::{
            RfDeactivateCommand, RfDiscoverCommand, RfDiscoverMapCommand, RfDiscoverSelectCommand,
            RfGetListenModeRoutingCommand, RfSetListenModeRoutingCommand,
        };

        let child = match packet.specialize() {
            Ok(c) => c,
            Err(err) => {
                warn!("[{}] failed to specialize NCI control packet: {err}", self.id);
                return Ok(());
            }
        };

        match child {
            CorePacket(packet) => match packet.specialize() {
                Ok(CoreResetCommand(ref cmd)) => self.core_reset(cmd),
                Ok(CoreInitCommand(cmd)) => self.core_init(cmd),
                Ok(CoreSetConfigCommand(ref cmd)) => self.core_set_config(cmd),
                Ok(CoreGetConfigCommand(ref cmd)) => self.core_config(cmd),
                Ok(CoreConnCreateCommand(ref cmd)) => self.core_conn_create(cmd),
                Ok(CoreConnCloseCommand(ref cmd)) => self.core_conn_close(cmd),
                Ok(CoreSetPowerSubStateCommand(ref cmd)) => self.core_set_power_sub_state(cmd),
                Ok(_) => {
                    warn!("unsupported core oid {:?}", packet.oid());
                    Ok(())
                }
                Err(err) => {
                    warn!("failed to specialize core packet: {err}");
                    Ok(())
                }
            },
            RfPacket(packet) => match packet.specialize() {
                Ok(RfDiscoverMapCommand(ref cmd)) => self.rf_discover_map(cmd),
                Ok(RfSetListenModeRoutingCommand(ref cmd)) => self.rf_set_listen_mode_routing(cmd),
                Ok(RfGetListenModeRoutingCommand(cmd)) => self.rf_listen_mode_routing(cmd),
                Ok(RfDiscoverCommand(ref cmd)) => self.rf_discover(cmd, now),
                Ok(RfDiscoverSelectCommand(ref cmd)) => self.rf_discover_select(cmd, now),
                Ok(RfDeactivateCommand(ref cmd)) => self.rf_deactivate(cmd, now),
                Ok(_) => {
                    warn!("unsupported rf oid {:?}", packet.oid());
                    Ok(())
                }
                Err(err) => {
                    warn!("failed to specialize rf packet: {err}");
                    Ok(())
                }
            },
            NfceePacket(packet) => match packet.specialize() {
                Ok(NfceeDiscoverCommand(cmd)) => self.nfcee_discover(cmd),
                Ok(NfceeModeSetCommand(ref cmd)) => self.nfcee_mode_set(cmd),
                Ok(_) => {
                    warn!("unsupported nfcee oid {:?}", packet.oid());
                    Ok(())
                }
                Err(err) => {
                    warn!("failed to specialize nfcee packet: {err}");
                    Ok(())
                }
            },
            ProprietaryPacket(packet) => match packet.specialize() {
                Ok(AndroidPacket(packet)) => match packet.specialize() {
                    Ok(AndroidGetCapsCommand(cmd)) => self.android_caps(cmd),
                    Ok(AndroidPassiveObserveModeCommand(ref cmd)) => {
                        self.android_passive_observe_mode(cmd, now)
                    }
                    Ok(AndroidSetPassiveObserverTechCommand(ref cmd)) => {
                        self.android_set_passive_observer_tech(cmd, now)
                    }
                    Ok(AndroidQueryPassiveObserveModeCommand(ref cmd)) => {
                        self.android_query_passive_observe_mode(cmd)
                    }
                    Ok(AndroidSetPassiveObserverExitFrameCommand(ref cmd)) => {
                        self.android_set_passive_observer_exit_frames(cmd)
                    }
                    Ok(_) => {
                        warn!("unsupported android sub oid {:?}", packet.android_sub_oid());
                        Ok(())
                    }
                    Err(err) => {
                        warn!("failed to specialize android packet: {err}");
                        Ok(())
                    }
                },
                Ok(_) => {
                    warn!("unsupported proprietary oid {:?}", packet.oid());
                    Ok(())
                }
                Err(err) => {
                    warn!("failed to specialize proprietary packet: {err}");
                    Ok(())
                }
            },
            nci::ControlPacketChild::None => {
                warn!("unsupported gid {:?}", packet.gid());
                Ok(())
            }
        }
    }

    /// Handle one NCI packet segment received from the DH. Segmented messages
    /// are reassembled here, separately for Control Messages and for each
    /// Logical Connection, as the DH can send a Control Message between two
    /// segments of a Data Message.
    pub fn handle_nci(&mut self, segment: &[u8], now: Instant) -> Result<()> {
        let Some((header_bytes, payload)) = segment.split_first_chunk::<HEADER_SIZE>() else {
            warn!("[{}] NCI packet shorter than header", self.id);
            return Ok(());
        };
        let header = match nci::PacketHeader::decode_full(header_bytes) {
            Ok(h) => h,
            Err(err) => {
                warn!("[{}] failed to decode NCI packet header: {err}", self.id);
                return Ok(());
            }
        };
        match header.mt() {
            nci::MessageType::Data => {
                let conn_id = match nci::DataPacket::decode(segment) {
                    Ok((p, _)) => p.conn_id(),
                    Err(err) => {
                        warn!("[{}] failed to decode NCI data packet: {err}", self.id);
                        return Ok(());
                    }
                };
                let Some(segments) = self.state.data_segments(conn_id) else {
                    warn!("[{}] invalid NCI data packet conn_id: {conn_id:?}", self.id);
                    return Ok(());
                };
                let packet = match reassemble(segments, *header_bytes, payload, &header) {
                    Ok(Some(packet)) => packet,
                    Ok(None) => return self.incomplete_data(conn_id),
                    Err(err) => {
                        warn!("[{}] {err}", self.id);
                        return Ok(());
                    }
                };
                match nci::DataPacket::decode(&packet) {
                    Ok((ref p, _)) => self.receive_data(p, now)?,
                    Err(err) => warn!("[{}] failed to decode NCI data packet: {err}", self.id),
                }
            }
            nci::MessageType::Command => {
                let segments = &mut self.state.command_segments;
                let packet = match reassemble(segments, *header_bytes, payload, &header) {
                    Ok(Some(packet)) => packet,
                    Ok(None) => return Ok(()),
                    Err(err) => {
                        warn!("[{}] {err}", self.id);
                        return Ok(());
                    }
                };
                match nci::ControlPacket::decode(&packet) {
                    Ok((ref p, _)) => self.receive_command(p, now)?,
                    Err(err) => warn!("[{}] failed to decode NCI command packet: {err}", self.id),
                }
            }
            mt => {
                warn!("[{}] unexpected message type {:?} in received NCI packet", self.id, mt);
            }
        }
        Ok(())
    }

    /// Handle one RF packet received from a peer device.
    pub fn handle_rf(&mut self, packet: &rf_packets::RfPacket, now: Instant) -> Result<()> {
        self.receive_rf(packet, now)
    }

    /// Handle a segment of a Data Message that is not the last one.
    ///
    /// [NCI] 4.4.4 Credits are counted in Data Packets, not in Data Messages:
    /// the DH spends one credit for each segment, and with a single credit
    /// it cannot send the next segment until that credit is given back.
    /// The credit for the last segment is given back when the complete
    /// message is processed (see rf_conn_data).
    fn incomplete_data(&mut self, conn_id: nci::ConnId) -> Result<()> {
        // Flow control is only enabled on the static RF connection, while an
        // RF interface is activated.
        let rf_active = matches!(
            self.state.rf_state,
            RfState::PollActive { .. } | RfState::ListenActive { .. }
        );
        if !matches!(conn_id, nci::ConnId::StaticRf) || !rf_active {
            return Ok(());
        }
        self.send_control(nci::CoreConnCreditsNotification {
            connections: vec![nci::ConnectionCredits {
                conn_id: nci::ConnId::StaticRf,
                credits: 1,
            }],
        })
    }

    /// Earliest scheduled timer deadline for RF inactivity, observe-mode exit
    /// frame timeout, or discovery polling.
    pub fn next_deadline(&self) -> Option<Instant> {
        let mut deadline: Option<Instant> = None;
        let mut push = |candidate: Instant| {
            deadline = Some(deadline.map_or(candidate, |d| d.min(candidate)));
        };

        let rf_active = matches!(
            self.state.rf_state,
            RfState::PollActive { .. }
                | RfState::ListenActive { .. }
                | RfState::WaitForSelectResponse { .. }
        );
        if (rf_active || self.state.remote_field_status == rf_packets::FieldStatus::FieldOn)
            && let Some(last_rx) = self.state.last_rf_received_time
        {
            push(last_rx + RF_INACTIVITY_TIMEOUT);
        }

        if self.state.rf_state == RfState::Discovery {
            if let Some(exit_start) = self.state.exit_frame_start_time {
                let timeout = if self.state.exit_frame_timeout.is_zero() {
                    DEFAULT_EXIT_FRAME_TIMEOUT
                } else {
                    self.state.exit_frame_timeout
                };
                push(exit_start + timeout);
            }

            if self.state.passive_observe_mode == 0 {
                match self.state.poll_timer {
                    PollTimer::Idle => (),
                    PollTimer::NextPollAt(t) | PollTimer::AwaitingResponses { deadline: t, .. } => {
                        push(t);
                    }
                }
            }
        }

        deadline
    }

    /// Advance internal controller timers at timestamp `now`.
    pub fn tick(&mut self, now: Instant) -> Result<()> {
        // Deactivate RF field / active connection if no RF packet received within 5000ms.
        if let Some(last_rx) = self.state.last_rf_received_time
            && now.saturating_duration_since(last_rx) >= RF_INACTIVITY_TIMEOUT
        {
            self.state.last_rf_received_time = None;
            if self.state.remote_field_status == rf_packets::FieldStatus::FieldOn {
                self.field_info(rf_packets::FieldStatus::FieldOff, 0, now)?;
            }
            match self.state.rf_state {
                RfState::PollActive { .. }
                | RfState::ListenActive { .. }
                | RfState::WaitForSelectResponse { .. } => {
                    self.enter_discovery(now + POLL_INTERVAL);
                    self.state.clear_data_segments(nci::ConnId::StaticRf);
                    self.send_control(nci::RfDeactivateNotification {
                        deactivation_type: nci::DeactivationType::Discovery,
                        deactivation_reason: nci::DeactivationReason::RfLinkLoss,
                    })?;
                }
                _ => {}
            }
        }

        if self.state.rf_state != RfState::Discovery {
            return Ok(());
        }

        if let Some(exit_frame_start_time) = self.state.exit_frame_start_time {
            let timeout = if self.state.exit_frame_timeout.is_zero() {
                DEFAULT_EXIT_FRAME_TIMEOUT
            } else {
                self.state.exit_frame_timeout
            };
            if now.saturating_duration_since(exit_frame_start_time) >= timeout {
                self.state.exit_frame_start_time = None;
                self.state.passive_observe_mode =
                    self.state.last_observe_mode_state.unwrap_or(nci::TechnologyMask::AllOn.into());
                self.sync_observe_mode_timers(now);
                info!("Turning observe mode back on, exit frame timeout has passed.");
                self.send_control(nci::PassiveObserverResumedNotification {})?;
            }
        }

        if self.state.passive_observe_mode != 0 {
            return Ok(());
        }

        match self.state.poll_timer {
            PollTimer::NextPollAt(next_poll_at) if now >= next_poll_at => {
                self.state.poll_timer = PollTimer::Idle;
                self.start_poll_cycle(now)?;
            }
            PollTimer::AwaitingResponses { started_at, deadline } if now >= deadline => {
                self.state.poll_timer = PollTimer::Idle;
                self.finish_poll_cycle(started_at, now)?;
            }
            PollTimer::Idle | PollTimer::NextPollAt(_) | PollTimer::AwaitingResponses { .. } => (),
        }

        Ok(())
    }

    fn start_poll_cycle(&mut self, now: Instant) -> Result<()> {
        self.state.rf_poll_responses.clear();
        let mut sent_poll = false;
        for configuration in &self.state.discover_configuration {
            let technology = match configuration.technology_and_mode {
                nci::RfTechnologyAndMode::NfcAPassivePollMode => rf_packets::Technology::NfcA,
                nci::RfTechnologyAndMode::NfcBPassivePollMode => rf_packets::Technology::NfcB,
                nci::RfTechnologyAndMode::NfcFPassivePollMode => rf_packets::Technology::NfcF,
                nci::RfTechnologyAndMode::NfcVPassivePollMode => rf_packets::Technology::NfcV,
                _ => continue,
            };
            sent_poll = true;
            self.tx_rf.push_back(
                rf_packets::PollCommand {
                    sender: self.id,
                    receiver: u16::MAX,
                    protocol: rf_packets::Protocol::Undetermined,
                    technology,
                    format: match configuration.technology_and_mode {
                        nci::RfTechnologyAndMode::NfcAPassivePollMode => {
                            rf_packets::PollingFrameFormat::Short
                        }
                        _ => rf_packets::PollingFrameFormat::Long,
                    },
                    bitrate: match configuration.technology_and_mode {
                        nci::RfTechnologyAndMode::NfcFPassivePollMode => {
                            rf_packets::BitRate::BitRate212KbitS
                        }
                        nci::RfTechnologyAndMode::NfcVPassivePollMode => {
                            rf_packets::BitRate::BitRate26KbitS
                        }
                        _ => rf_packets::BitRate::BitRate106KbitS,
                    },
                    power_level: 255,
                    payload: match configuration.technology_and_mode {
                        nci::RfTechnologyAndMode::NfcAPassivePollMode => vec![0x52],
                        nci::RfTechnologyAndMode::NfcBPassivePollMode => vec![0x05, 0x00, 0x00],
                        _ => vec![],
                    },
                }
                .try_into()?,
            );
        }

        if sent_poll {
            self.state.poll_timer = PollTimer::AwaitingResponses {
                started_at: now,
                deadline: now + POLL_RESPONSE_TIMEOUT,
            };
        }
        Ok(())
    }

    fn finish_poll_cycle(&mut self, started_at: Instant, now: Instant) -> Result<()> {
        if self.state.rf_state != RfState::Discovery {
            return Ok(());
        }
        if self.state.rf_poll_responses.is_empty() {
            self.state.poll_timer = if self.has_poll_configuration() {
                PollTimer::NextPollAt((started_at + POLL_INTERVAL).max(now))
            } else {
                PollTimer::Idle
            };
            return Ok(());
        }

        debug!("[{}] received {} poll response(s)", self.id, self.state.rf_poll_responses.len());

        // [NCI] 2.0 Section 5.2.2 (Discovery)
        // If the NFCC discovers only one remote NFC Endpoint supporting one RF Protocol,
        // the NFCC SHALL activate the RF Interface directly and send RF_INTF_ACTIVATED_NTF
        // (Poll Mode) to the DH, changing state to RFST_POLL_ACTIVE.
        if let [poll_response] = self.state.rf_poll_responses.as_slice() {
            let rf_protocol = poll_response.rf_protocol.into();
            let rf_interface = self.state.select_interface(RfMode::Poll, rf_protocol);
            return self.activate_poll_interface(0, rf_protocol, rf_interface, now);
        }

        // Send RF_DISCOVER_NTF messages to the DH to notify discovery and allow DH
        // to select the interface.
        self.state.rf_state = RfState::WaitForHostSelect;
        let last_index = self.state.rf_poll_responses.len() - 1;
        for (index, response) in self.state.rf_poll_responses.clone().iter().enumerate() {
            self.send_control(nci::RfDiscoverNotification {
                rf_discovery_id: nci::RfDiscoveryId::from_index(index),
                rf_protocol: response.rf_protocol.into(),
                rf_technology_and_mode: match response.rf_technology {
                    rf_packets::Technology::NfcA => nci::RfTechnologyAndMode::NfcAPassivePollMode,
                    rf_packets::Technology::NfcB => nci::RfTechnologyAndMode::NfcBPassivePollMode,
                    technology => return Err(Error::UnsupportedPollTechnology(technology)),
                },
                rf_technology_specific_parameters: response
                    .rf_technology_specific_parameters
                    .clone(),
                notification_type: if index == last_index {
                    nci::DiscoverNotificationType::LastNotification
                } else {
                    nci::DiscoverNotificationType::MoreNotifications
                },
            })?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests;
