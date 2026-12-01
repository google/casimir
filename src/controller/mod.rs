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
use futures::StreamExt;
use log::{debug, info, warn};
use pdl_runtime::Packet;
use rf::POLL_RESPONSE_TIMEOUT;
use std::future::Future;
use std::pin::pin;
use std::time::Instant;
use tokio::sync::mpsc;
use tokio::time;

use crate::packets::{nci, rf as rf_packets};

/// Error returned by controller state transitions and packet handling.
#[derive(thiserror::Error, Debug)]
#[non_exhaustive]
pub enum Error {
    /// Underlying I/O stream error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Failed to decode an NCI or RF packet.
    #[error(transparent)]
    Decode(#[from] pdl_runtime::DecodeError),
    /// Failed to encode an NCI or RF packet.
    #[error(transparent)]
    Encode(#[from] pdl_runtime::EncodeError),
    /// Integer conversion overflow while encoding packet fields.
    #[error(transparent)]
    TryFromInt(#[from] std::num::TryFromIntError),
    /// Outbound NCI packet was shorter than its common header.
    #[error(transparent)]
    PacketTooShort(#[from] crate::packets::PacketTooShort),
    /// Failed to send an RF packet on the controller channel.
    #[error(transparent)]
    RfSend(#[from] mpsc::error::SendError<rf_packets::RfPacket>),
    /// Incoming NCI stream ended.
    #[error("nci channel closed")]
    NciChannelClosed,
    /// Incoming RF channel closed.
    #[error("rf_rx channel closed")]
    RfChannelClosed,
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

impl From<crate::packets::Error> for Error {
    fn from(err: crate::packets::Error) -> Self {
        match err {
            crate::packets::Error::Io(e) => Error::Io(e),
            crate::packets::Error::Decode(e) => Error::Decode(e),
            crate::packets::Error::PacketTooShort(e) => Error::PacketTooShort(e),
        }
    }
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

/// State of an NFCC instance.
pub struct Controller<'a> {
    id: u16,
    nci_stream: nci::StreamRefMut<'a>,
    nci_writer: nci::Writer,
    rf_rx: mpsc::UnboundedReceiver<rf_packets::RfPacket>,
    rf_tx: mpsc::UnboundedSender<rf_packets::RfPacket>,
    state: State,
}

impl<'a> Controller<'a> {
    /// Create a new NFCC instance with default configuration.
    pub fn new(
        id: u16,
        nci_stream: nci::StreamRefMut<'a>,
        nci_writer: nci::Writer,
        rf_rx: mpsc::UnboundedReceiver<rf_packets::RfPacket>,
        rf_tx: mpsc::UnboundedSender<rf_packets::RfPacket>,
    ) -> Controller<'a> {
        Controller {
            id,
            nci_stream,
            nci_writer,
            rf_rx,
            rf_tx,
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
                start_time: Instant::now(),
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
            },
        }
    }

    async fn send_control(
        &mut self,
        packet: impl TryInto<nci::ControlPacket, Error = pdl_runtime::EncodeError>,
    ) -> Result<()> {
        Ok(self.nci_writer.write(&packet.try_into()?.encode_to_vec()?).await?)
    }

    async fn send_data(&mut self, packet: impl Into<nci::DataPacket>) -> Result<()> {
        Ok(self.nci_writer.write(&packet.into().encode_to_vec()?).await?)
    }

    fn send_rf(
        &self,
        packet: impl TryInto<rf_packets::RfPacket, Error = pdl_runtime::EncodeError>,
    ) -> Result<()> {
        self.rf_tx.send(packet.try_into()?)?;
        Ok(())
    }

    async fn receive_command(&mut self, packet: nci::ControlPacket) -> Result<()> {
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
                Ok(CoreResetCommand(cmd)) => self.core_reset(cmd).await,
                Ok(CoreInitCommand(cmd)) => self.core_init(cmd).await,
                Ok(CoreSetConfigCommand(cmd)) => self.core_set_config(cmd).await,
                Ok(CoreGetConfigCommand(cmd)) => self.core_config(cmd).await,
                Ok(CoreConnCreateCommand(cmd)) => self.core_conn_create(cmd).await,
                Ok(CoreConnCloseCommand(cmd)) => self.core_conn_close(cmd).await,
                Ok(CoreSetPowerSubStateCommand(cmd)) => self.core_set_power_sub_state(cmd).await,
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
                Ok(RfDiscoverMapCommand(cmd)) => self.rf_discover_map(cmd).await,
                Ok(RfSetListenModeRoutingCommand(cmd)) => {
                    self.rf_set_listen_mode_routing(cmd).await
                }
                Ok(RfGetListenModeRoutingCommand(cmd)) => self.rf_listen_mode_routing(cmd).await,
                Ok(RfDiscoverCommand(cmd)) => self.rf_discover(cmd).await,
                Ok(RfDiscoverSelectCommand(cmd)) => self.rf_discover_select(cmd).await,
                Ok(RfDeactivateCommand(cmd)) => self.rf_deactivate(cmd).await,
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
                Ok(NfceeDiscoverCommand(cmd)) => self.nfcee_discover(cmd).await,
                Ok(NfceeModeSetCommand(cmd)) => self.nfcee_mode_set(cmd).await,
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
                    Ok(AndroidGetCapsCommand(cmd)) => self.android_caps(cmd).await,
                    Ok(AndroidPassiveObserveModeCommand(cmd)) => {
                        self.android_passive_observe_mode(cmd).await
                    }
                    Ok(AndroidSetPassiveObserverTechCommand(cmd)) => {
                        self.android_set_passive_observer_tech(cmd).await
                    }
                    Ok(AndroidQueryPassiveObserveModeCommand(cmd)) => {
                        self.android_query_passive_observe_mode(cmd).await
                    }
                    Ok(AndroidSetPassiveObserverExitFrameCommand(cmd)) => {
                        self.android_set_passive_observer_exit_frames(cmd).await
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
    async fn receive_nci(&mut self, segment: &[u8]) -> Result<()> {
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
                    Ok(None) => return self.incomplete_data(conn_id).await,
                    Err(err) => {
                        warn!("[{}] {err}", self.id);
                        return Ok(());
                    }
                };
                match nci::DataPacket::decode(&packet) {
                    Ok((p, _)) => self.receive_data(p).await?,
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
                    Ok((p, _)) => self.receive_command(p).await?,
                    Err(err) => warn!("[{}] failed to decode NCI command packet: {err}", self.id),
                }
            }
            mt => {
                warn!("[{}] unexpected message type {:?} in received NCI packet", self.id, mt);
            }
        }
        Ok(())
    }

    /// Handle a segment of a Data Message that is not the last one.
    ///
    /// [NCI] 4.4.4 Credits are counted in Data Packets, not in Data Messages:
    /// the DH spends one credit for each segment, and with a single credit
    /// it cannot send the next segment until that credit is given back.
    /// The credit for the last segment is given back when the complete
    /// message is processed (see rf_conn_data).
    async fn incomplete_data(&mut self, conn_id: nci::ConnId) -> Result<()> {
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
        .await
    }

    async fn run_until<O>(&mut self, future: impl Future<Output = O>) -> Result<O> {
        let mut future = pin!(future);
        loop {
            tokio::select! {
                packet = self.nci_stream.next() => {
                    let packet = match packet {
                        Some(Ok(p)) => p,
                        Some(Err(err)) => {
                            warn!("[{}] failed to read NCI packet: {err}", self.id);
                            continue;
                        }
                        None => return Err(Error::NciChannelClosed),
                    };
                    self.receive_nci(&packet).await?;
                },
                rf_packet = self.rf_rx.recv() => {
                    self.receive_rf(rf_packet.ok_or(Error::RfChannelClosed)?).await?;
                },
                output = &mut future => break Ok(output)
            }
        }
    }

    /// Timer handler method. This function is invoked at regular interval
    /// on the NFCC instance and is used to drive internal timers.
    async fn tick(&mut self) -> Result<()> {
        // Deactivate RF field / active connection if no RF packet received within 5000ms
        if let Some(last_rx) = self.state.last_rf_received_time
            && last_rx.elapsed() > Duration::from_millis(5000)
        {
            self.state.last_rf_received_time = None;
            if self.state.remote_field_status == rf_packets::FieldStatus::FieldOn {
                self.field_info(rf_packets::FieldStatus::FieldOff, 0).await?;
            }
            match self.state.rf_state {
                RfState::PollActive { .. }
                | RfState::ListenActive { .. }
                | RfState::WaitForSelectResponse { .. } => {
                    self.state.rf_state = RfState::Discovery;
                    self.state.clear_data_segments(nci::ConnId::StaticRf);
                    self.send_control(nci::RfDeactivateNotification {
                        deactivation_type: nci::DeactivationType::Discovery,
                        deactivation_reason: nci::DeactivationReason::RfLinkLoss,
                    })
                    .await?;
                }
                _ => {}
            }
        }

        if self.state.rf_state != RfState::Discovery {
            return Ok(());
        }

        if let Some(exit_frame_start_time) = self.state.exit_frame_start_time {
            let timeout_ms = if self.state.exit_frame_timeout.as_millis() > 0 {
                self.state.exit_frame_timeout.as_millis()
            } else {
                2000
            };
            let elapsed_ms = exit_frame_start_time.elapsed().as_millis();
            if elapsed_ms > timeout_ms {
                self.state.exit_frame_start_time = None;
                self.state.passive_observe_mode =
                    self.state.last_observe_mode_state.unwrap_or(nci::TechnologyMask::AllOn.into());
                info!("Turning observe mode back on, exit frame timeout has passed.");
                self.send_control(nci::PassiveObserverResumedNotification {}).await?;
            }
        }

        //info!("[{}] poll", self.id);

        // In this state the NFCC stays in Poll Mode and/or Listen Mode (based
        // on the discovery configuration) until at least one Remote NFC
        // Endpoint is detected or the RF Discovery Process is stopped by
        // the DH.
        //
        // The following implements the Poll Mode Discovery, Listen Mode
        // Discover is implicitly implemented in response to poll and
        // select commands.

        // RF Discovery is ongoing and no peer device has been discovered
        // so far. Send a RF poll command for all enabled technologies.
        if self.state.passive_observe_mode != 0 {
            return Ok(());
        }

        self.state.rf_poll_responses.clear();
        for configuration in &self.state.discover_configuration {
            self.send_rf(rf_packets::PollCommand {
                sender: self.id,
                receiver: u16::MAX,
                protocol: rf_packets::Protocol::Undetermined,
                technology: match configuration.technology_and_mode {
                    nci::RfTechnologyAndMode::NfcAPassivePollMode => rf_packets::Technology::NfcA,
                    nci::RfTechnologyAndMode::NfcBPassivePollMode => rf_packets::Technology::NfcB,
                    nci::RfTechnologyAndMode::NfcFPassivePollMode => rf_packets::Technology::NfcF,
                    nci::RfTechnologyAndMode::NfcVPassivePollMode => rf_packets::Technology::NfcV,
                    _ => continue,
                },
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
            })?;
        }

        // Wait for poll responses to return.
        self.run_until(time::sleep(Duration::from_millis(POLL_RESPONSE_TIMEOUT))).await?;

        // Check if device was activated in Listen mode during
        // the poll interval, or if the discovery got cancelled.
        if self.state.rf_state != RfState::Discovery || self.state.rf_poll_responses.is_empty() {
            return Ok(());
        }

        // While polling, if the NFCC discovers just one Remote NFC Endpoint
        // that supports just one protocol, the NFCC SHALL try to automatically
        // activate it. The NFCC SHALL first establish any underlying
        // protocol(s) with the Remote NFC Endpoint that are needed by the
        // configured RF Interface. On completion, the NFCC SHALL activate the
        // RF Interface and send RF_INTF_ACTIVATED_NTF (Poll Mode) to the DH.
        // At this point, the state is changed to RFST_POLL_ACTIVE. If the
        // protocol activation is not successful, the NFCC SHALL send
        // CORE_GENERIC_ERROR_NTF to the DH with status
        // DISCOVERY_TARGET_ACTIVATION_FAILED and SHALL stay in the
        // RFST_DISCOVERY state.
        debug!("[{}] received {} poll response(s)", self.id, self.state.rf_poll_responses.len());

        if self.state.passive_observe_mode != 0 {
            return Ok(());
        }

        // [NCI] 2.0 Section 5.2.2 (Discovery)
        // If the NFCC discovers only one remote NFC Endpoint supporting one RF Protocol,
        // the NFCC SHALL activate the RF Interface directly and send RF_INTF_ACTIVATED_NTF
        // (Poll Mode) to the DH, changing state to RFST_POLL_ACTIVE.
        if let [poll_response] = self.state.rf_poll_responses.as_slice() {
            let rf_protocol = poll_response.rf_protocol.into();
            let rf_interface = self.state.select_interface(RfMode::Poll, rf_protocol);
            return self.activate_poll_interface(0, rf_protocol, rf_interface);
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
            })
            .await?;
        }

        Ok(())
    }

    /// Main NFCC instance routine.
    pub async fn run(
        id: u16,
        nci_stream: nci::StreamRefMut<'a>,
        nci_writer: nci::Writer,
        rf_rx: mpsc::UnboundedReceiver<rf_packets::RfPacket>,
        rf_tx: mpsc::UnboundedSender<rf_packets::RfPacket>,
    ) -> Result<()> {
        // Local controller state.
        let mut nfcc = Controller::new(id, nci_stream, nci_writer, rf_rx, rf_tx);

        // Timer for tick events (200ms standard NFC Forum polling cycle).
        let mut timer = time::interval(Duration::from_millis(200));

        loop {
            nfcc.run_until(timer.tick()).await?;
            nfcc.tick().await?;
        }
    }
}

#[cfg(test)]
mod tests;
