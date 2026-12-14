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

use crate::{
    controller::{self, Controller},
    drain_queue::DrainQueue,
    packets::rf,
};
use log::warn;
use pdl_runtime::Packet;
use std::{
    collections::{BTreeMap, VecDeque},
    time::Instant,
};

/// Error returned by Casimir scene operations.
#[derive(thiserror::Error, Debug)]
#[non_exhaustive]
pub enum Error {
    /// Controller execution error.
    #[error(transparent)]
    Controller(#[from] controller::Error),
    /// Packet decoding failure.
    #[error(transparent)]
    Decode(#[from] pdl_runtime::DecodeError),
    /// RF packet did not contain the 2-byte sender ID header.
    #[error("RF packet too short: got {actual} bytes, expected at least {expected}")]
    RfPacketTooShort { actual: usize, expected: usize },
    /// Scene already contains `MAX_DEVICES` connected devices.
    #[error("max number of connections reached")]
    MaxConnectionsReached,
    /// Referenced device ID does not exist in the scene.
    #[error("unknown device id {0}")]
    UnknownDevice(Id),
    /// Referenced device ID is not an NCI controller.
    #[error("device {0} is not an NCI controller")]
    NotAnNciDevice(Id),
}

/// Result returned by Casimir scene operations.
pub type Result<T> = std::result::Result<T, Error>;

/// The maximum number of devices supported by the emulator.
pub const MAX_DEVICES: usize = 128;

/// Device identifier, unique for the lifetime of active connections and never
/// equal to the RF broadcast sentinel `u16::MAX`.
pub type Id = u16;

/// Serialized NCI packet segment exchanged with a host transport.
pub type NciPacket = Vec<u8>;

/// Policy controlling RF packet delivery between devices in a [`Casimir`] scene.
///
/// Disconnect `RfLinkLoss` notifications emitted by [`Casimir::remove_device`]
/// bypass this filter.
pub trait RfFilter: Send {
    /// Return whether `sender` is allowed to transmit `packet` onto the RF medium.
    fn allow_tx(&self, _sender: Id, _packet: &rf::RfPacket) -> bool {
        true
    }

    /// Return whether `packet` from `sender` should be delivered to `receiver`.
    fn allow_rx(&self, _sender: Id, _receiver: Id, _packet: &rf::RfPacket) -> bool {
        true
    }
}

struct AllowAll;

impl RfFilter for AllowAll {}

const RF_BROADCAST_ID: Id = u16::MAX;
const RF_SENDER_HEADER_LEN: usize = size_of::<Id>();

/// Every valid synchronous RF exchange in [`Controller`] is at most one request
/// (depth 0) followed by one reply (depth 1): poll command/response, ISO-DEP
/// select command/response, or ListenActive empty/unrouted data auto-reply.
/// Depth 2 can only occur in a pathological loop such as two `ListenActive`
/// controllers echoing empty presence-check frames.
const MAX_RF_HOPS: usize = 2;

enum DeviceEntry {
    Controller(Box<Controller>),
    RfPeer,
}

fn collect_controller_outputs(
    id: Id,
    controller: &mut Controller,
    next_depth: usize,
    tx_nci: &mut VecDeque<(Id, NciPacket)>,
    pending_rf: &mut VecDeque<(Id, rf::RfPacket, usize)>,
) {
    tx_nci.extend(controller.drain_nci().map(|seg| (id, seg)));
    pending_rf.extend(controller.drain_rf().map(|pkt| (id, pkt, next_depth)));
}

/// Synchronous sans-I/O NFC emulation scene coordinating NCI controllers and
/// external RF peers.
pub struct Casimir {
    next_id: Id,
    devices: BTreeMap<Id, DeviceEntry>,
    rf_filter: Box<dyn RfFilter>,
    tx_nci: VecDeque<(Id, NciPacket)>,
    tx_rf: VecDeque<(Id, rf::RfPacket)>,
}

impl Default for Casimir {
    fn default() -> Self {
        Self::new()
    }
}

impl Casimir {
    /// Create an empty scene that delivers RF packets between all connected peers.
    pub fn new() -> Self {
        Self::with_rf_filter(Box::new(AllowAll))
    }

    /// Create an empty scene using `rf_filter` to gate RF transmission and delivery.
    pub fn with_rf_filter(rf_filter: Box<dyn RfFilter>) -> Self {
        Casimir {
            next_id: 0,
            devices: BTreeMap::new(),
            rf_filter,
            tx_nci: VecDeque::new(),
            tx_rf: VecDeque::new(),
        }
    }

    fn alloc_id(&mut self) -> Result<Id> {
        if self.devices.len() >= MAX_DEVICES {
            return Err(Error::MaxConnectionsReached);
        }
        while self.next_id == RF_BROADCAST_ID || self.devices.contains_key(&self.next_id) {
            self.next_id = self.next_id.wrapping_add(1);
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        Ok(id)
    }

    /// Register a new emulated NFCC controller initialized at `now`.
    pub fn add_controller(&mut self, now: Instant) -> Result<Id> {
        let id = self.alloc_id()?;
        self.devices.insert(id, DeviceEntry::Controller(Box::new(Controller::new(id, now))));
        Ok(id)
    }

    /// Register an external RF peer (such as an RF socket, gRPC control channel,
    /// or virtual tag) that sends and receives `rf::RfPacket` values directly.
    pub fn add_rf_device(&mut self) -> Result<Id> {
        let id = self.alloc_id()?;
        self.devices.insert(id, DeviceEntry::RfPeer);
        Ok(id)
    }

    /// Remove device `id` from the scene, purging its queued outbound packets and
    /// notifying remaining peers with `RfLinkLoss`. Returns `false` if `id` was
    /// not present.
    pub fn remove_device(&mut self, id: Id, now: Instant) -> bool {
        if self.devices.remove(&id).is_none() {
            return false;
        }
        self.tx_nci.retain(|(target, _)| *target != id);
        self.tx_rf.retain(|(target, _)| *target != id);

        let peer_ids: Vec<Id> = self.devices.keys().copied().collect();
        let mut pending_rf = VecDeque::new();
        for peer_id in peer_ids {
            let deactivate: rf::RfPacket = rf::DeactivateNotification {
                type_: rf::DeactivateType::Discovery,
                reason: rf::DeactivateReason::RfLinkLoss,
                sender: id,
                receiver: peer_id,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: 255,
                technology: rf::Technology::NfcA,
                protocol: rf::Protocol::Undetermined,
            }
            .try_into()
            .expect("DeactivateNotification encoding is infallible");

            self.deliver_rf_packet(peer_id, deactivate, now, 1, &mut pending_rf);
        }
        self.route_rf(pending_rf, now);
        true
    }

    /// Deliver one NCI packet segment from the host to controller `id`.
    pub fn handle_nci(&mut self, id: Id, segment: &[u8], now: Instant) -> Result<()> {
        let controller = match self.devices.get_mut(&id) {
            Some(DeviceEntry::Controller(controller)) => controller,
            Some(DeviceEntry::RfPeer) => return Err(Error::NotAnNciDevice(id)),
            None => return Err(Error::UnknownDevice(id)),
        };

        let result = controller.handle_nci(segment, now);
        let mut pending_rf = VecDeque::new();
        collect_controller_outputs(id, controller, 0, &mut self.tx_nci, &mut pending_rf);
        self.route_rf(pending_rf, now);
        result?;
        Ok(())
    }

    /// Inject a typed RF packet into the scene using `packet.sender()` as the
    /// transmitting device ID.
    pub fn handle_rf(&mut self, packet: rf::RfPacket, now: Instant) -> Result<()> {
        let sender = packet.sender();
        if !self.devices.contains_key(&sender) {
            return Err(Error::UnknownDevice(sender));
        }
        self.route_rf(VecDeque::from([(sender, packet, 0)]), now);
        Ok(())
    }

    /// Decode a raw RF frame from external peer `sender`, overwriting the 2-byte
    /// little-endian sender ID header with `sender`, and route it through the scene.
    pub fn handle_rf_bytes(&mut self, sender: Id, packet_bytes: &[u8], now: Instant) -> Result<()> {
        if !self.devices.contains_key(&sender) {
            return Err(Error::UnknownDevice(sender));
        }
        let mut owned = packet_bytes.to_vec();
        let Some(sender_bytes) = owned.first_chunk_mut::<RF_SENDER_HEADER_LEN>() else {
            return Err(Error::RfPacketTooShort {
                actual: owned.len(),
                expected: RF_SENDER_HEADER_LEN,
            });
        };
        *sender_bytes = sender.to_le_bytes();
        let (packet, _) = rf::RfPacket::decode(&owned)?;
        self.handle_rf(packet, now)
    }

    /// Earliest scheduled timer deadline across all controllers in the scene.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.devices
            .values()
            .filter_map(|entry| match entry {
                DeviceEntry::Controller(controller) => controller.next_deadline(),
                DeviceEntry::RfPeer => None,
            })
            .min()
    }

    /// Advance timers for all controllers at timestamp `now`.
    pub fn tick(&mut self, now: Instant) {
        let mut pending_rf = VecDeque::new();
        for (&id, entry) in &mut self.devices {
            let DeviceEntry::Controller(controller) = entry else {
                continue;
            };
            if let Err(err) = controller.tick(now) {
                warn!("[{id}] controller tick error: {err}");
            }
            collect_controller_outputs(id, controller, 0, &mut self.tx_nci, &mut pending_rf);
        }
        self.route_rf(pending_rf, now);
    }

    /// Drain queued outbound NCI segments addressed to host transports.
    /// Dropping the iterator early leaves unconsumed segments queued.
    pub fn drain_nci(&mut self) -> impl ExactSizeIterator<Item = (Id, NciPacket)> + '_ {
        DrainQueue(&mut self.tx_nci)
    }

    /// Drain queued outbound RF packets addressed to external RF peers.
    /// Dropping the iterator early leaves unconsumed packets queued.
    pub fn drain_rf(&mut self) -> impl ExactSizeIterator<Item = (Id, rf::RfPacket)> + '_ {
        DrainQueue(&mut self.tx_rf)
    }

    fn deliver_rf_packet(
        &mut self,
        receiver: Id,
        packet: rf::RfPacket,
        now: Instant,
        next_depth: usize,
        pending_rf: &mut VecDeque<(Id, rf::RfPacket, usize)>,
    ) {
        match self.devices.get_mut(&receiver) {
            Some(DeviceEntry::Controller(controller)) => {
                if let Err(err) = controller.handle_rf(&packet, now) {
                    warn!("[{receiver}] controller RF error: {err}");
                }
                collect_controller_outputs(
                    receiver,
                    controller,
                    next_depth,
                    &mut self.tx_nci,
                    pending_rf,
                );
            }
            Some(DeviceEntry::RfPeer) => {
                self.tx_rf.push_back((receiver, packet));
            }
            None => (),
        }
    }

    fn route_rf(&mut self, mut pending_rf: VecDeque<(Id, rf::RfPacket, usize)>, now: Instant) {
        while let Some((sender, packet, depth)) = pending_rf.pop_front() {
            if depth >= MAX_RF_HOPS {
                warn!("[{sender}] dropping RF packet after exceeding {MAX_RF_HOPS} chained hops");
                continue;
            }
            if !self.rf_filter.allow_tx(sender, &packet) {
                continue;
            }

            let target = packet.receiver();
            let recipients: Vec<Id> = self
                .devices
                .keys()
                .copied()
                .filter(|&receiver| {
                    receiver != sender
                        && (target == RF_BROADCAST_ID || target == receiver)
                        && self.rf_filter.allow_rx(sender, receiver, &packet)
                })
                .collect();

            for receiver in recipients {
                self.deliver_rf_packet(receiver, packet.clone(), now, depth + 1, &mut pending_rf);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::nci;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    fn encode_nci(
        packet: impl TryInto<nci::ControlPacket, Error = pdl_runtime::EncodeError>,
    ) -> Vec<u8> {
        packet.try_into().unwrap().encode_to_vec().unwrap()
    }

    #[test]
    fn test_casimir_controller_reset_and_discovery_poll_to_rf_peer() {
        let t0 = Instant::now();
        let mut casimir = Casimir::new();
        let ctrl_id = casimir.add_controller(t0).unwrap();
        let rf_peer_id = casimir.add_rf_device().unwrap();

        casimir
            .handle_nci(
                ctrl_id,
                &encode_nci(nci::CoreResetCommand { reset_type: nci::ResetType::ResetConfig }),
                t0,
            )
            .unwrap();
        let reset_msgs: Vec<_> = casimir.drain_nci().collect();
        assert_eq!(reset_msgs.len(), 2);
        assert_eq!(reset_msgs[0].0, ctrl_id);
        assert_eq!(reset_msgs[0].1[..2], [0x40, 0x00]);
        assert_eq!(reset_msgs[1].1[..2], [0x60, 0x00]);

        casimir
            .handle_nci(
                ctrl_id,
                &encode_nci(nci::RfDiscoverCommand {
                    configurations: vec![nci::DiscoverConfiguration {
                        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                        discovery_frequency: 1,
                    }],
                }),
                t0,
            )
            .unwrap();
        assert_eq!(casimir.drain_nci().next().unwrap().1[..2], [0x41, 0x03]);

        let deadline = casimir.next_deadline().unwrap();
        casimir.tick(deadline);

        let (target_id, rf_pkt) = casimir.drain_rf().next().unwrap();
        assert_eq!(target_id, rf_peer_id);
        assert_eq!(rf_pkt.sender(), ctrl_id);
        assert!(matches!(rf_pkt.specialize().unwrap(), rf::RfPacketChild::PollCommand(_)));
    }

    #[test]
    fn test_casimir_routes_controller_to_controller_activation() {
        let t0 = Instant::now();
        let mut casimir = Casimir::new();
        let poller = casimir.add_controller(t0).unwrap();
        let listener = casimir.add_controller(t0).unwrap();

        casimir
            .handle_nci(
                listener,
                &encode_nci(nci::RfDiscoverCommand {
                    configurations: vec![nci::DiscoverConfiguration {
                        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                        discovery_frequency: 1,
                    }],
                }),
                t0,
            )
            .unwrap();
        casimir
            .handle_nci(
                poller,
                &encode_nci(nci::RfDiscoverCommand {
                    configurations: vec![nci::DiscoverConfiguration {
                        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                        discovery_frequency: 1,
                    }],
                }),
                t0,
            )
            .unwrap();
        let _ = casimir.drain_nci().count();

        let poll_at = casimir.next_deadline().unwrap();
        casimir.tick(poll_at);
        let finish_at = casimir.next_deadline().unwrap();
        assert!(finish_at > poll_at);
        casimir.tick(finish_at);

        let activated: Vec<_> = casimir
            .drain_nci()
            .filter(|(_, pkt)| pkt.get(..2) == Some(&[0x61, 0x05]))
            .map(|(id, _)| id)
            .collect();
        assert!(activated.contains(&poller));
        assert!(activated.contains(&listener));
    }

    struct PairFilter {
        allow_tx: bool,
        allowed_pair: Option<(Id, Id)>,
    }

    impl RfFilter for PairFilter {
        fn allow_tx(&self, _sender: Id, _packet: &rf::RfPacket) -> bool {
            self.allow_tx
        }
        fn allow_rx(&self, sender: Id, receiver: Id, _packet: &rf::RfPacket) -> bool {
            self.allowed_pair.is_none_or(|pair| pair == (sender, receiver))
        }
    }

    fn field_on_packet(sender: Id, receiver: Id) -> rf::RfPacket {
        rf::FieldInfo {
            sender,
            receiver,
            technology: rf::Technology::NfcA,
            protocol: rf::Protocol::Undetermined,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: 255,
            field_status: rf::FieldStatus::FieldOn,
        }
        .try_into()
        .unwrap()
    }

    #[test]
    fn test_casimir_rf_filter_blocks_tx() {
        let mut casimir =
            Casimir::with_rf_filter(Box::new(PairFilter { allow_tx: false, allowed_pair: None }));
        let t0 = Instant::now();
        let a = casimir.add_rf_device().unwrap();
        let _b = casimir.add_rf_device().unwrap();

        casimir.handle_rf(field_on_packet(a, RF_BROADCAST_ID), t0).unwrap();
        assert_eq!(casimir.drain_rf().len(), 0);
    }

    #[test]
    fn test_casimir_rf_filter_gates_rx_by_sender_and_receiver() {
        let mut casimir = Casimir::with_rf_filter(Box::new(PairFilter {
            allow_tx: true,
            allowed_pair: Some((1, 2)),
        }));
        casimir.next_id = 1;
        let t0 = Instant::now();
        let a = casimir.add_rf_device().unwrap();
        let b = casimir.add_rf_device().unwrap();
        let _c = casimir.add_rf_device().unwrap();

        casimir.handle_rf(field_on_packet(a, RF_BROADCAST_ID), t0).unwrap();
        let delivered: Vec<_> = casimir.drain_rf().collect();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].0, b);
        assert_eq!(delivered[0].1.sender(), a);
    }

    #[test]
    fn test_casimir_handle_rf_bytes_rejects_short_packet() {
        let t0 = Instant::now();
        let mut casimir = Casimir::new();
        let a = casimir.add_rf_device().unwrap();

        assert!(matches!(
            casimir.handle_rf_bytes(a, &[0x01], t0),
            Err(Error::RfPacketTooShort { actual: 1, expected: 2 })
        ));
    }

    #[test]
    fn test_casimir_handle_rf_bytes_rewrites_sender_and_isolates_unicast() {
        let t0 = Instant::now();
        let mut casimir = Casimir::new();
        casimir.next_id = 0x0102;
        let a = casimir.add_rf_device().unwrap();
        let b = casimir.add_rf_device().unwrap();
        let _c = casimir.add_rf_device().unwrap();
        let raw = field_on_packet(0x9999, b).encode_to_vec().unwrap();

        casimir.handle_rf_bytes(a, &raw, t0).unwrap();
        let delivered: Vec<_> = casimir.drain_rf().collect();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].0, b);
        assert_eq!(delivered[0].1.sender(), a);
    }

    #[test]
    fn test_casimir_remove_device_purges_queues_and_notifies_peers() {
        let t0 = Instant::now();
        let mut casimir = Casimir::new();
        let ctrl = casimir.add_controller(t0).unwrap();
        let peer = casimir.add_rf_device().unwrap();

        casimir
            .handle_nci(
                ctrl,
                &encode_nci(nci::CoreResetCommand { reset_type: nci::ResetType::KeepConfig }),
                t0,
            )
            .unwrap();
        assert!(casimir.remove_device(ctrl, t0 + Duration::from_millis(20)));
        assert!(!casimir.remove_device(ctrl, t0 + Duration::from_millis(20)));
        assert_eq!(casimir.drain_nci().len(), 0);

        let (target, pkt) = casimir.drain_rf().next().unwrap();
        assert_eq!(target, peer);
        assert_eq!(pkt.sender(), ctrl);
        assert!(matches!(
            pkt.specialize().unwrap(),
            rf::RfPacketChild::DeactivateNotification(ntf)
                if ntf.reason() == rf::DeactivateReason::RfLinkLoss
        ));
    }

    #[test]
    fn test_casimir_stops_listen_active_empty_data_loop() {
        struct CountingFilter(Arc<AtomicUsize>);
        impl RfFilter for CountingFilter {
            fn allow_tx(&self, _sender: Id, _packet: &rf::RfPacket) -> bool {
                self.0.fetch_add(1, Ordering::Relaxed);
                true
            }
        }

        let tx_count = Arc::new(AtomicUsize::new(0));
        let mut casimir = Casimir::with_rf_filter(Box::new(CountingFilter(tx_count.clone())));
        let t0 = Instant::now();
        let a = casimir.add_controller(t0).unwrap();
        let b = casimir.add_controller(t0).unwrap();

        let listen_cmd = encode_nci(nci::RfDiscoverCommand {
            configurations: vec![nci::DiscoverConfiguration {
                technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                discovery_frequency: 1,
            }],
        });
        casimir.handle_nci(a, &listen_cmd, t0).unwrap();
        casimir.handle_nci(b, &listen_cmd, t0).unwrap();

        for (sender, receiver) in [(b, a), (a, b)] {
            let select: rf::RfPacket = rf::IsoDepT4ATSelectCommand {
                sender,
                receiver,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: 255,
                param: 0x80,
            }
            .try_into()
            .unwrap();
            casimir.handle_rf(select, t0).unwrap();
        }

        tx_count.store(0, Ordering::Relaxed);
        let empty_presence_check: rf::RfPacket = rf::Data {
            sender: b,
            receiver: a,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: 255,
            protocol: rf::Protocol::IsoDep,
            technology: rf::Technology::NfcA,
            data: vec![],
        }
        .try_into()
        .unwrap();
        casimir.handle_rf(empty_presence_check, t0).unwrap();

        assert_eq!(tx_count.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn test_casimir_skips_broadcast_id() {
        let mut casimir = Casimir::new();
        casimir.next_id = RF_BROADCAST_ID;
        let first = casimir.add_rf_device().unwrap();
        assert_eq!(first, 0);
    }

    #[test]
    fn test_casimir_enforces_max_devices() {
        let mut casimir = Casimir::new();
        for _ in 0..MAX_DEVICES {
            casimir.add_rf_device().unwrap();
        }
        assert!(matches!(casimir.add_rf_device(), Err(Error::MaxConnectionsReached)));
    }

    #[test]
    fn test_casimir_rejects_unknown_and_wrong_kind_device_ids() {
        let t0 = Instant::now();
        let mut casimir = Casimir::new();
        let rf_id = casimir.add_rf_device().unwrap();
        let missing_id = 42;

        assert!(matches!(
            casimir.handle_nci(missing_id, &[0x20, 0x00, 0x00], t0),
            Err(Error::UnknownDevice(42))
        ));
        assert!(
            matches!(casimir.handle_nci(rf_id, &[0x20, 0x00, 0x00], t0), Err(Error::NotAnNciDevice(id)) if id == rf_id)
        );
        assert!(matches!(
            casimir.handle_rf(field_on_packet(missing_id, rf_id), t0),
            Err(Error::UnknownDevice(42))
        ));
        assert!(matches!(
            casimir.handle_rf_bytes(missing_id, &[0x00, 0x00], t0),
            Err(Error::UnknownDevice(42))
        ));
    }
}
