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

//! NFCC and RF emulator.

#![cfg_attr(
    test,
    allow(
        clippy::indexing_slicing,
        clippy::panic,
        clippy::panic_in_result_fn,
        clippy::unwrap_used
    )
)]

mod proto;
mod transport;

use ::casimir::{Casimir, Id, RfFilter, packets::rf};
use argh::FromArgs;
use log::{error, info};
use parking_lot::Mutex;
use proto::{casimir, casimir_grpc};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddrV4},
    process::ExitCode,
    sync::Arc,
};
use thiserror::Error;
use tokio::{net::TcpListener, select};
use transport::Transport;

#[derive(Error, Debug)]
enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Grpc(#[from] grpcio::Error),
}

/// Identify the device type.
pub enum DeviceType {
    Nci,
    Rf,
}

/// Represent shared contextual information.
pub struct DeviceInformation {
    id: Id,
    position: u32,
    r#type: DeviceType,
}

struct PositionFilter {
    context: Arc<Mutex<HashMap<Id, DeviceInformation>>>,
}

impl RfFilter for PositionFilter {
    fn allow_rx(&self, sender: Id, receiver: Id, _packet: &rf::RfPacket) -> bool {
        let context = self.context.lock();
        matches!(
            (context.get(&sender), context.get(&receiver)),
            (Some(a), Some(b)) if a.position == b.position
        )
    }
}

#[derive(Clone)]
struct Service {
    context: Arc<Mutex<HashMap<Id, DeviceInformation>>>,
}

impl From<&DeviceInformation> for casimir::Device {
    fn from(info: &DeviceInformation) -> Self {
        let mut device = casimir::Device::new();
        device.set_device_id(u32::from(info.id));
        device.set_position(info.position);
        match info.r#type {
            DeviceType::Nci => device.set_nci(casimir::Device_Nci::default()),
            DeviceType::Rf => device.set_rf(casimir::Device_Rf::default()),
        }
        device
    }
}

impl casimir_grpc::Casimir for Service {
    fn list_devices(
        &mut self,
        _ctx: grpcio::RpcContext<'_>,
        _req: casimir::ListDevicesRequest,
        sink: grpcio::UnarySink<casimir::ListDevicesResponse>,
    ) {
        let mut response = casimir::ListDevicesResponse::new();
        response.set_device(
            self.context.lock().values().map(casimir::Device::from).collect::<Vec<_>>().into(),
        );
        sink.success(response);
    }

    fn get_device(
        &mut self,
        _ctx: grpcio::RpcContext<'_>,
        req: casimir::GetDeviceRequest,
        sink: grpcio::UnarySink<casimir::GetDeviceResponse>,
    ) {
        let context = self.context.lock();
        match u16::try_from(req.get_device_id()).ok().and_then(|id| context.get(&id)) {
            Some(info) => {
                let mut response = casimir::GetDeviceResponse::new();
                response.set_device(info.into());
                sink.success(response)
            }
            None => sink.fail(grpcio::RpcStatus::with_message(
                grpcio::RpcStatusCode::INVALID_ARGUMENT,
                format!("device_id {} not found", req.get_device_id()),
            )),
        };
    }

    fn move_device(
        &mut self,
        _ctx: grpcio::RpcContext<'_>,
        req: casimir::MoveDeviceRequest,
        sink: grpcio::UnarySink<casimir::MoveDeviceResponse>,
    ) {
        let mut context = self.context.lock();
        match u16::try_from(req.get_device_id()).ok().and_then(|id| context.get_mut(&id)) {
            Some(info) => {
                info.position = req.get_position();
                sink.success(casimir::MoveDeviceResponse::default())
            }
            None => sink.fail(grpcio::RpcStatus::with_message(
                grpcio::RpcStatusCode::INVALID_ARGUMENT,
                format!("device_id {} not found", req.get_device_id()),
            )),
        };
    }
}

#[derive(FromArgs, Debug)]
/// Nfc emulator.
struct Opt {
    #[argh(option, long = "nci-port", default = "7000")]
    /// configure the TCP port for the NCI server.
    nci: u16,
    #[argh(option, long = "rf-port", default = "7001")]
    /// configure the TCP port for the RF server.
    rf: u16,
    #[argh(option, long = "grpc-port", default = "50051")]
    /// configure the gRPC port.
    grpc: u16,
}

async fn run() -> Result<(), Error> {
    env_logger::init_from_env(
        env_logger::Env::default().filter_or(env_logger::DEFAULT_FILTER_ENV, "debug"),
    );

    let opt: Opt = argh::from_env();
    let nci_listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, opt.nci)).await?;
    let rf_listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, opt.rf)).await?;
    let context = Arc::new(Mutex::new(HashMap::new()));
    let mut casimir =
        Casimir::with_rf_filter(Box::new(PositionFilter { context: context.clone() }));
    let mut transport = Transport::new();

    info!("Listening for NCI connections at address 127.0.0.1:{}", opt.nci);
    info!("Listening for RF connections at address 127.0.0.1:{}", opt.rf);
    info!("Listening for gRPC connections at address 127.0.0.1:{}", opt.grpc);

    let env = Arc::new(grpcio::Environment::new(1));
    let service = casimir_grpc::create_casimir(Service { context: context.clone() });
    let quota = grpcio::ResourceQuota::new(Some("CasimirQuota")).resize_memory(1024 * 1024);
    let channel_builder = grpcio::ChannelBuilder::new(env.clone()).set_resource_quota(quota);

    let mut server = grpcio::ServerBuilder::new(env)
        .register_service(service)
        .channel_args(channel_builder.build_args())
        .build()?;
    server.add_listening_port(
        format!("127.0.0.1:{}", opt.grpc),
        grpcio::ServerCredentials::insecure(),
    )?;
    server.start();

    loop {
        select! {
            result = nci_listener.accept() => {
                let (socket, addr) = result?;
                info!("Incoming NCI connection from {addr}");
                let (socket_rx, socket_tx) = socket.into_split();
                let now = tokio::time::Instant::now().into_std();
                match casimir.add_controller(now) {
                    Ok(id) => {
                        context.lock().insert(id, DeviceInformation {
                            id, position: u32::from(id), r#type: DeviceType::Nci,
                        });
                        transport.attach_nci(id, socket_rx, socket_tx);
                        info!("Accepted NCI connection from {addr} with id {id}");
                    }
                    Err(err) => error!("Failed to accept NCI connection from {addr}: {err}"),
                }
            },
            result = rf_listener.accept() => {
                let (socket, addr) = result?;
                info!("Incoming RF connection from {addr}");
                let (socket_rx, socket_tx) = socket.into_split();
                match casimir.add_rf_device() {
                    Ok(id) => {
                        context.lock().insert(id, DeviceInformation {
                            id, position: u32::from(id), r#type: DeviceType::Rf,
                        });
                        transport.attach_rf(id, socket_rx, socket_tx);
                        info!("Accepted RF connection from {addr} with id {id}");
                    }
                    Err(err) => error!("Failed to accept RF connection from {addr}: {err}"),
                }
            },
            now = Transport::wait_for_tick(casimir.next_deadline()) => {
                casimir.tick(now);
            },
            Some(event) = transport.next_event() => {
                let now = tokio::time::Instant::now().into_std();
                if let Some(id) = transport.handle_event(&mut casimir, event, now) {
                    context.lock().remove(&id);
                }
            },
        }
        transport.drain_outputs(&mut casimir);
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(err) = run().await {
        eprintln!("Error: {err}");
        let mut source = std::error::Error::source(&err);
        while let Some(cause) = source {
            eprintln!("Caused by: {cause}");
            source = cause.source();
        }
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
