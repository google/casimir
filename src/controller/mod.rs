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
use anyhow::Result;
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
            },
        }
    }

    async fn send_control(
        &mut self,
        packet: impl TryInto<nci::ControlPacket, Error = pdl_runtime::EncodeError>,
    ) -> Result<()> {
        self.nci_writer.write(&packet.try_into()?.encode_to_vec()?).await
    }

    async fn send_data(&mut self, packet: impl Into<nci::DataPacket>) -> Result<()> {
        self.nci_writer.write(&packet.into().encode_to_vec()?).await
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
                        None => return Err(anyhow::anyhow!("nci channel closed")),
                    };
                    let Some(header_bytes) = packet.get(..3) else {
                        warn!("[{}] NCI packet shorter than header", self.id);
                        continue;
                    };
                    let header = match nci::PacketHeader::decode_full(header_bytes) {
                        Ok(h) => h,
                        Err(err) => {
                            warn!("[{}] failed to decode NCI packet header: {err}", self.id);
                            continue;
                        }
                    };
                    match header.mt() {
                        nci::MessageType::Data => {
                            match nci::DataPacket::decode(&packet) {
                                Ok((p, _)) => self.receive_data(p).await?,
                                Err(err) => warn!("[{}] failed to decode NCI data packet: {err}", self.id),
                            }
                        }
                        nci::MessageType::Command => {
                            match nci::ControlPacket::decode(&packet) {
                                Ok((p, _)) => self.receive_command(p).await?,
                                Err(err) => warn!("[{}] failed to decode NCI command packet: {err}", self.id),
                            }
                        }
                        mt => {
                            warn!("[{}] unexpected message type {:?} in received NCI packet", self.id, mt);
                        }
                    }
                },
                rf_packet = self.rf_rx.recv() => {
                    self.receive_rf(
                        rf_packet.ok_or(anyhow::anyhow!("rf_rx channel closed"))?,
                    )
                    .await?;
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
            if self.state.remote_field_status == rf_packets::FieldStatus::FieldOn {
                self.field_info(rf_packets::FieldStatus::FieldOff, 0).await?;
            }
            match self.state.rf_state {
                RfState::PollActive { .. }
                | RfState::ListenActive { .. }
                | RfState::WaitForSelectResponse { .. } => {
                    self.state.rf_state = RfState::Discovery;
                    self.state.last_rf_received_time = None;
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
                    technology => {
                        anyhow::bail!("unsupported technology {technology:?} in poll response")
                    }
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
