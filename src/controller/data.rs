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

use crate::packets::{nci, rf};
use anyhow::Result;
use log::{info, warn};
use std::time::Instant;

use super::{Controller, RfState};

impl Controller<'_> {
    async fn rf_conn_data(&mut self, packet: nci::DataPacket) -> Result<()> {
        info!("[{}] received data on RF logical connection", self.id);

        // TODO(henrichataing) implement credit based control flow.
        match self.state.rf_state {
            RfState::PollActive {
                id,
                rf_technology,
                rf_protocol: rf::Protocol::IsoDep,
                rf_interface: nci::RfInterfaceType::IsoDep,
                ..
            }
            | RfState::ListenActive {
                id,
                rf_technology,
                rf_protocol: rf::Protocol::IsoDep,
                rf_interface: nci::RfInterfaceType::IsoDep,
                ..
            } => {
                self.state.last_rf_received_time = Some(Instant::now());
                self.send_rf(rf::Data {
                    receiver: id,
                    sender: self.id,
                    bitrate: rf::BitRate::BitRate106KbitS,
                    power_level: 255,
                    protocol: rf::Protocol::IsoDep,
                    technology: rf_technology,
                    data: packet.payload().into(),
                })?;
                // Resplenish the credit count for the RF Connection.
                self.send_control(nci::CoreConnCreditsNotification {
                    connections: vec![nci::ConnectionCredits {
                        conn_id: nci::ConnId::StaticRf,
                        credits: 1,
                    }],
                })
                .await
            }
            RfState::PollActive {
                rf_protocol: rf::Protocol::IsoDep,
                rf_interface: nci::RfInterfaceType::Frame,
                ..
            } => {
                println!("ISO-DEP frame data {:?}", packet.payload());
                match packet.payload() {
                    // RATS command
                    // TODO(henrichataing) Send back the response received from
                    // the peer in the RF packet.
                    [0xe0, _] => {
                        warn!("[{}] frame RATS command", self.id);
                        self.send_data(nci::DataPacket {
                            mt: nci::MessageType::Data,
                            conn_id: nci::ConnId::StaticRf,
                            cr: 0,
                            payload: self.state.rf_activation_parameters.clone(),
                        })
                        .await?;
                    }
                    // DESELECT command
                    // TODO(henrichataing) check if the command should be
                    // forwarded to the peer, and if it warrants a response
                    [0xc2] => warn!("[{}] unimplemented frame DESELECT command", self.id),
                    // SLP_REQ command
                    // No response is expected for this command.
                    // TODO(henrichataing) forward a deactivation request to
                    // the peer and deactivate the local interface.
                    [0x50, 0x00] => warn!("[{}] unimplemented frame SLP_REQ command", self.id),
                    _ => anyhow::bail!(
                        "unimplemented NFC-A raw frame command: {:?}",
                        packet.payload()
                    ),
                }
                // Resplenish the credit count for the RF Connection.
                self.send_control(nci::CoreConnCreditsNotification {
                    connections: vec![nci::ConnectionCredits {
                        conn_id: nci::ConnId::StaticRf,
                        credits: 1,
                    }],
                })
                .await
            }
            RfState::PollActive { rf_protocol, rf_interface, .. }
            | RfState::ListenActive { rf_protocol, rf_interface, .. } => {
                anyhow::bail!(
                    "unsupported combination of RF protocol {rf_protocol:?} and interface {rf_interface:?}"
                )
            }
            _ => {
                warn!(
                    "[{}] ignored RF data packet while not in active listen or poll mode",
                    self.id
                );
                Ok(())
            }
        }
    }

    fn hci_conn_data(&self) {
        info!("[{}] received data on HCI logical connection", self.id);
    }

    async fn dynamic_conn_data(&mut self, conn_id: u8, packet: nci::DataPacket) -> Result<()> {
        info!("[{}] received data on dynamic logical connection", self.id);
        let response = packet.payload();

        self.send_data(nci::DataPacket {
            mt: nci::MessageType::Data,
            conn_id: nci::ConnId::from_dynamic(conn_id),
            cr: 0,
            payload: response.to_vec(),
        })
        .await?;

        // Resplenish the credit count for the HCI Connection.
        self.send_control(nci::CoreConnCreditsNotification {
            connections: vec![nci::ConnectionCredits {
                conn_id: nci::ConnId::from_dynamic(conn_id),
                credits: 1,
            }],
        })
        .await
    }

    pub(super) async fn receive_data(&mut self, packet: nci::DataPacket) -> Result<()> {
        info!("[{}] receive_data({})", self.id, u8::from(packet.conn_id()));

        match packet.conn_id() {
            nci::ConnId::StaticRf => self.rf_conn_data(packet).await,
            nci::ConnId::StaticHci => {
                self.hci_conn_data();
                Ok(())
            }
            nci::ConnId::Dynamic(id) => self.dynamic_conn_data(*id, packet).await,
        }
    }

    pub(super) async fn data_packet(&mut self, data: rf::Data) -> Result<()> {
        info!("[{}] data_packet()", self.id);

        match (self.state.rf_state, data.protocol()) {
            (
                RfState::PollActive {
                    id, rf_technology, rf_protocol: rf::Protocol::IsoDep, ..
                }
                | RfState::ListenActive {
                    id, rf_technology, rf_protocol: rf::Protocol::IsoDep, ..
                },
                rf::Protocol::IsoDep,
            ) if data.sender() == id && data.technology() == rf_technology => {
                if matches!(self.state.rf_state, RfState::ListenActive { .. }) {
                    let payload = data.data();

                    // Autonomous NFCC T4T Presence Check / NDEF probe fast-path
                    let is_gesture_exchange = payload.len() >= 11
                        && payload.starts_with(&[0x00, 0xA4, 0x04, 0x00])
                        && payload
                            .get(5..)
                            .is_some_and(|s| s.starts_with(&[0xA0, 0x00, 0x00, 0x04, 0x76, 0x09]));

                    if !is_gesture_exchange {
                        if payload.starts_with(&[0x00, 0xA4, 0x04, 0x00, 0x07, 0xD2, 0x76])
                            || payload.starts_with(&[0x00, 0xA4, 0x00])
                            || payload.starts_with(&[0x00, 0xB0])
                        {
                            self.state.last_rf_received_time = Some(Instant::now());
                            self.send_rf(rf::Data {
                                receiver: id,
                                sender: self.id,
                                bitrate: rf::BitRate::BitRate106KbitS,
                                power_level: 255,
                                protocol: rf::Protocol::IsoDep,
                                technology: rf_technology,
                                data: vec![0x6A, 0x82],
                            })?;
                            return Ok(());
                        }

                        if payload.is_empty() {
                            self.state.last_rf_received_time = Some(Instant::now());
                            self.send_rf(rf::Data {
                                receiver: id,
                                sender: self.id,
                                bitrate: rf::BitRate::BitRate106KbitS,
                                power_level: 255,
                                protocol: rf::Protocol::IsoDep,
                                technology: rf_technology,
                                data: vec![],
                            })?;
                            return Ok(());
                        }
                    }
                }
                self.state.last_rf_received_time = Some(Instant::now());
                self.send_data(nci::DataPacket {
                    mt: nci::MessageType::Data,
                    conn_id: nci::ConnId::StaticRf,
                    cr: 0,
                    payload: data.data().clone(),
                })
                .await
            }
            (RfState::PollActive { id, .. } | RfState::ListenActive { id, .. }, _)
                if id != data.sender() =>
            {
                warn!("[{}] ignored RF data packet sent from an un-selected device", self.id);
                Ok(())
            }
            (RfState::PollActive { .. } | RfState::ListenActive { .. }, _) => {
                anyhow::bail!("unsupported combination of technology and protocol")
            }
            (_, _) => {
                warn!("[{}] ignored RF data packet received in inactive state", self.id);
                Ok(())
            }
        }
    }
}
