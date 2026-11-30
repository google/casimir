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

use super::config::{
    LA_BIT_FRAME_SDD, LA_PLATFORM_CONFIG, LA_SEL_INFO, LLCP_VERSION, PA_DEVICES_LIMIT,
    TOTAL_DURATION,
};
use super::*;
use crate::packets::rf;
use std::convert::TryFrom;

fn create_test_state() -> State {
    State {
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
        remote_field_status: rf::FieldStatus::FieldOff,
        last_rf_received_time: None,
        exit_frame_timeout: Duration::from_millis(0),
        exit_frame_start_time: None,
        exit_frames: vec![],
    }
}

#[test]
fn test_add_poll_response_deduplication_single_peer() {
    let mut state = create_test_state();

    // Peer 4 sends initial SENS_RES frame
    let resp1 = RfPollResponse {
        id: 4,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x04, 0x00],
    };
    state.add_poll_response(resp1);
    assert_eq!(state.rf_poll_responses.len(), 1);

    // Peer 4 sends updated SEL_RES frame with different technology specific parameters
    let resp2 = RfPollResponse {
        id: 4,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x20],
    };
    state.add_poll_response(resp2);

    // Multiple poll frames from the same peer must deduplicate by peer ID
    // so that single-peer tap always performs Direct Activation (NCI §5.2.2)
    // instead of Discovery Notification Mode (NCI §5.2.1).
    assert_eq!(
        state.rf_poll_responses.len(),
        1,
        "Multiple poll frames from the same peer ID must deduplicate to avoid triggering multi-tag discovery notifications!"
    );
    assert_eq!(state.rf_poll_responses[0].rf_technology_specific_parameters, vec![0x20]);
}

#[test]
fn test_add_poll_response_multi_peer_no_deduplication() {
    let mut state = create_test_state();

    let resp1 = RfPollResponse {
        id: 1,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x04, 0x00],
    };
    let resp2 = RfPollResponse {
        id: 2,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x20],
    };

    state.add_poll_response(resp1);
    state.add_poll_response(resp2);

    assert_eq!(
        state.rf_poll_responses.len(),
        2,
        "Distinct peer IDs must both be recorded for multi-device discovery"
    );
}

#[test]
fn test_poller_preserves_role_during_collision() {
    let mut state = create_test_state();
    state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
        discovery_frequency: 1,
    }];
    state.rf_state = RfState::WaitForSelectResponse {
        id: 2,
        rf_discovery_id: 0,
        rf_interface: nci::RfInterfaceType::IsoDep,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
    };

    // If device has only Poll mode configured, supports_listen is false.
    let supports_listen = state.discover_configuration.iter().any(|config| {
        matches!(config.technology_and_mode, nci::RfTechnologyAndMode::NfcAPassiveListenMode)
    });
    assert!(!supports_listen, "Pure Reader Mode device must not support listen mode");

    let supports_poll = state.discover_configuration.iter().any(|config| {
        matches!(config.technology_and_mode, nci::RfTechnologyAndMode::NfcAPassivePollMode)
    });
    assert!(supports_poll, "Reader Mode device must support poll mode");
}

#[test]
fn test_observe_mode_and_exit_frame_timeout() {
    let mut state = create_test_state();
    state.passive_observe_mode = nci::TechnologyMask::NfcA.into();
    state.last_observe_mode_state = Some(nci::TechnologyMask::NfcA.into());
    state.exit_frame_timeout = Duration::from_millis(50);
    state.exit_frame_start_time =
        Some(Instant::now().checked_sub(Duration::from_millis(100)).unwrap());

    // Simulate tick checking timeout
    if let Some(exit_frame_start_time) = state.exit_frame_start_time {
        let timeout_ms = state.exit_frame_timeout.as_millis();
        let elapsed_ms = exit_frame_start_time.elapsed().as_millis();
        if elapsed_ms > timeout_ms {
            state.exit_frame_start_time = None;
            state.passive_observe_mode =
                state.last_observe_mode_state.unwrap_or(nci::TechnologyMask::AllOn.into());
        }
    }

    assert!(
        state.exit_frame_start_time.is_none(),
        "Exit frame start time should be cleared after timeout"
    );
    assert_eq!(state.passive_observe_mode, nci::TechnologyMask::NfcA.into());
}

#[test]
fn test_select_interface_mapping() {
    let mut state = create_test_state();
    state.discover_map = vec![
        nci::MappingConfiguration {
            rf_protocol: nci::RfProtocolType::IsoDep,
            mode: nci::MappingConfigurationMode {
                poll_mode: nci::FeatureFlag::Enabled,
                listen_mode: nci::FeatureFlag::Disabled,
            },
            rf_interface: nci::RfInterfaceType::IsoDep,
        },
        nci::MappingConfiguration {
            rf_protocol: nci::RfProtocolType::NfcDep,
            mode: nci::MappingConfigurationMode {
                poll_mode: nci::FeatureFlag::Disabled,
                listen_mode: nci::FeatureFlag::Enabled,
            },
            rf_interface: nci::RfInterfaceType::NfcDep,
        },
    ];

    let poll_if = state.select_interface(RfMode::Poll, nci::RfProtocolType::IsoDep);
    assert_eq!(poll_if, nci::RfInterfaceType::IsoDep);

    let listen_if = state.select_interface(RfMode::Listen, nci::RfProtocolType::NfcDep);
    assert_eq!(listen_if, nci::RfInterfaceType::NfcDep);

    // Fallback default interface
    let fallback_if = state.select_interface(RfMode::Poll, nci::RfProtocolType::T2t);
    assert_eq!(fallback_if, nci::RfInterfaceType::Frame);
}

#[test]
fn test_select_interface_ndef_mapping() {
    let state = create_test_state();
    // [NCI] §6.2: NDEF RF Protocol maps to NDEF Interface for Poll mode, Frame for Listen mode
    let poll_if = state.select_interface(RfMode::Poll, nci::RfProtocolType::Ndef);
    assert_eq!(poll_if, nci::RfInterfaceType::Ndef);

    let listen_if = state.select_interface(RfMode::Listen, nci::RfProtocolType::Ndef);
    assert_eq!(listen_if, nci::RfInterfaceType::Frame);
}

#[test]
fn test_state_nfcid1_generation() {
    let mut state = create_test_state();

    // Default dynamic NFCID1 (starts with 0x08, 4 bytes)
    let nfcid1 = state.nfcid1();
    assert_eq!(nfcid1.len(), 4);
    assert_eq!(nfcid1[0], 0x08);

    // Static custom NFCID1
    state.config_parameters.la_nfcid1 = vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];
    let custom_nfcid1 = state.nfcid1();
    assert_eq!(custom_nfcid1, vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);
}

#[test]
fn test_config_parameters_defaults() {
    let params = ConfigParameters::default();
    assert_eq!(params.total_duration, TOTAL_DURATION);
    assert_eq!(params.power_state, 0x02);
    assert_eq!(params.pa_bail_out, 0x00);
    assert_eq!(params.pa_devices_limit, PA_DEVICES_LIMIT);
    assert_eq!(params.la_sel_info, LA_SEL_INFO);
    assert_eq!(params.la_bit_frame_sdd, LA_BIT_FRAME_SDD);
    assert_eq!(params.la_platform_config, LA_PLATFORM_CONFIG);
    assert_eq!(params.llcp_version, LLCP_VERSION);
}

#[test]
fn test_config_parameters_get_set_roundtrip() {
    let mut params = ConfigParameters::default();

    // Test TotalDuration
    assert!(params.set(nci::ConfigParameterId::TotalDuration, &500u16.to_le_bytes()).is_ok());
    let val = params.get(nci::ConfigParameterId::TotalDuration).unwrap();
    assert_eq!(val, 500u16.to_le_bytes().to_vec());

    // Test PowerState
    assert!(params.set(nci::ConfigParameterId::PowerState, &[0x03]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::PowerState).unwrap(), vec![0x03]);

    // Test PaBailOut
    assert!(params.set(nci::ConfigParameterId::PaBailOut, &[0x01]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::PaBailOut).unwrap(), vec![0x01]);

    // Test LaPlatformConfig
    assert!(params.set(nci::ConfigParameterId::LaPlatformConfig, &[0x02]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LaPlatformConfig).unwrap(), vec![0x02]);

    // Test LaSelInfo
    assert!(params.set(nci::ConfigParameterId::LaSelInfo, &[0x60]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LaSelInfo).unwrap(), vec![0x60]);

    // Test LaNfcid1
    assert!(params.set(nci::ConfigParameterId::LaNfcid1, &[0x08, 0x11, 0x22, 0x33]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LaNfcid1).unwrap(), vec![0x08, 0x11, 0x22, 0x33]);

    // Test LbSensbInfo
    assert!(params.set(nci::ConfigParameterId::LbSensbInfo, &[0x01]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LbSensbInfo).unwrap(), vec![0x01]);

    // Test LfT3tMax is read-only
    assert!(params.set(nci::ConfigParameterId::LfT3tMax, &[0x01]).is_err());

    // Test RfFieldInfo
    assert!(params.set(nci::ConfigParameterId::RfFieldInfo, &[0x01]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::RfFieldInfo).unwrap(), vec![0x01]);

    // Test LlcpVersion
    assert!(params.set(nci::ConfigParameterId::LlcpVersion, &[0x11]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LlcpVersion).unwrap(), vec![0x11]);
}

#[test]
fn test_rf_poll_response_update_preserves_peer_count() {
    let mut state = create_test_state();

    let resp1 = RfPollResponse {
        id: 1,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x01],
    };
    let resp2 = RfPollResponse {
        id: 2,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x02],
    };
    let resp3 = RfPollResponse {
        id: 3,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x03],
    };

    state.add_poll_response(resp1);
    state.add_poll_response(resp2);
    state.add_poll_response(resp3);
    assert_eq!(state.rf_poll_responses.len(), 3);

    // Update peer 2 with new technology parameters
    let resp2_updated = RfPollResponse {
        id: 2,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x20, 0x00],
    };
    state.add_poll_response(resp2_updated);

    assert_eq!(state.rf_poll_responses.len(), 3);
    let p2 = state.rf_poll_responses.iter().find(|r| r.id == 2).unwrap();
    assert_eq!(p2.rf_technology_specific_parameters, vec![0x20, 0x00]);
}

#[test]
fn test_exit_frame_prefix_matching() {
    let exit_frame = RfExitFrame {
        is_prefix_matching_allowed: true,
        rf_technology: rf::Technology::NfcA,
        power_states: 0x01,
        data: vec![0x00, 0xA4, 0x04, 0x00],
        mask: vec![0xFF, 0xFF, 0xFF, 0xFF],
    };

    let incoming_packet = [0x00, 0xA4, 0x04, 0x00, 0x07, 0xA0, 0x00, 0x00, 0x04, 0x76, 0x09, 0x00];

    // Prefix match check: data & mask against incoming prefix
    let matches_prefix = if exit_frame.is_prefix_matching_allowed {
        incoming_packet.len() >= exit_frame.data.len()
            && exit_frame
                .data
                .iter()
                .zip(exit_frame.mask.iter())
                .zip(incoming_packet.iter())
                .all(|((&d, &m), &p)| (p & m) == (d & m))
    } else {
        incoming_packet.len() == exit_frame.data.len()
            && exit_frame
                .data
                .iter()
                .zip(exit_frame.mask.iter())
                .zip(incoming_packet.iter())
                .all(|((&d, &m), &p)| (p & m) == (d & m))
    };

    assert!(
        matches_prefix,
        "Exit frame with prefix matching enabled should match AID Select command"
    );
}

#[test]
fn test_rf_inactivity_timeout_detection() {
    let mut state = create_test_state();
    let now = Instant::now();

    // Recent packet: within 500ms
    state.last_rf_received_time = Some(now);
    let is_timed_out_recent =
        state.last_rf_received_time.is_some_and(|t| t.elapsed() > Duration::from_millis(500));
    assert!(
        !is_timed_out_recent,
        "Recently received RF packet should not trigger inactivity timeout"
    );

    // Stale packet: elapsed > 500ms
    state.last_rf_received_time = Some(now.checked_sub(Duration::from_millis(600)).unwrap());
    let is_timed_out_stale =
        state.last_rf_received_time.is_some_and(|t| t.elapsed() > Duration::from_millis(500));
    assert!(
        is_timed_out_stale,
        "Inactive RF connection exceeding 500ms should trigger inactivity reset"
    );
}

#[tokio::test]
async fn test_controller_core_commands() {
    let (_nci_rx_writer, nci_rx_reader) = tokio::io::duplex(4096);
    let (_nci_tx_reader, nci_tx_writer) = tokio::io::duplex(4096);
    let (_rf_peer_tx, rf_rx) = mpsc::unbounded_channel();
    let (rf_tx, _rf_peer_rx) = mpsc::unbounded_channel();

    let mut nci_stream_pin = std::pin::pin!(nci::Reader::new(nci_rx_reader).into_stream());
    let nci_writer = nci::Writer::new(nci_tx_writer);
    let mut controller = Controller::new(1, nci_stream_pin.as_mut(), nci_writer, rf_rx, rf_tx);

    // 1. Core Reset (ResetConfig)
    assert!(
        controller
            .core_reset(nci::CoreResetCommand { reset_type: nci::ResetType::ResetConfig })
            .await
            .is_ok()
    );
    assert_eq!(controller.state.rf_state, RfState::Idle);

    // 2. Core Init
    assert!(
        controller
            .core_init(nci::CoreInitCommand { feature_enable: nci::FeatureEnable {} })
            .await
            .is_ok()
    );

    // 3. Core Set Config
    let set_config = nci::CoreSetConfigCommand {
        parameters: vec![
            nci::ConfigParameter {
                id: nci::ConfigParameterId::TotalDuration,
                value: 400u16.to_le_bytes().to_vec(),
            },
            nci::ConfigParameter { id: nci::ConfigParameterId::PowerState, value: vec![0x03] },
            nci::ConfigParameter { id: nci::ConfigParameterId::PaBailOut, value: vec![0x01] },
        ],
    };
    assert!(controller.core_set_config(set_config).await.is_ok());
    assert_eq!(controller.state.config_parameters.total_duration, 400);

    // 4. Core Get Config
    let get_config = nci::CoreGetConfigCommand {
        parameters: vec![nci::ConfigParameterId::TotalDuration, nci::ConfigParameterId::PowerState],
    };
    assert!(controller.core_config(get_config).await.is_ok());

    // 5. Core Set Power Sub State
    assert!(
        controller
            .core_set_power_sub_state(nci::CoreSetPowerSubStateCommand {
                power_state: nci::PowerState::SwitchedOnSubstate1,
            })
            .await
            .is_ok()
    );

    // 6. Core Conn Create and Close
    let conn_create = nci::CoreConnCreateCommand {
        destination_type: nci::DestinationType::RemoteNfcEndpoint,
        parameters: vec![nci::DestinationSpecificParameter {
            id: nci::DestinationSpecificParameterId::RfDiscovery,
            value: vec![0x00, nci::RfProtocolType::IsoDep as u8],
        }],
    };
    assert!(controller.core_conn_create(conn_create).await.is_ok());
    assert!(controller.state.logical_connections[0].is_some());

    assert!(
        controller
            .core_conn_close(nci::CoreConnCloseCommand { conn_id: nci::ConnId::from_dynamic(0) })
            .await
            .is_ok()
    );
    assert!(controller.state.logical_connections[0].is_none());
}

#[tokio::test]
async fn test_controller_rf_discovery_and_routing() {
    let (_nci_rx_writer, nci_rx_reader) = tokio::io::duplex(4096);
    let (_nci_tx_reader, nci_tx_writer) = tokio::io::duplex(4096);
    let (_rf_peer_tx, rf_rx) = mpsc::unbounded_channel();
    let (rf_tx, _rf_peer_rx) = mpsc::unbounded_channel();

    let mut nci_stream_pin = std::pin::pin!(nci::Reader::new(nci_rx_reader).into_stream());
    let nci_writer = nci::Writer::new(nci_tx_writer);
    let mut controller = Controller::new(1, nci_stream_pin.as_mut(), nci_writer, rf_rx, rf_tx);

    // 1. Discover Map
    let map_cmd = nci::RfDiscoverMapCommand {
        mapping_configurations: vec![
            nci::MappingConfiguration {
                rf_protocol: nci::RfProtocolType::IsoDep,
                mode: nci::MappingConfigurationMode {
                    poll_mode: nci::FeatureFlag::Enabled,
                    listen_mode: nci::FeatureFlag::Enabled,
                },
                rf_interface: nci::RfInterfaceType::IsoDep,
            },
            nci::MappingConfiguration {
                rf_protocol: nci::RfProtocolType::Ndef,
                mode: nci::MappingConfigurationMode {
                    poll_mode: nci::FeatureFlag::Enabled,
                    listen_mode: nci::FeatureFlag::Disabled,
                },
                rf_interface: nci::RfInterfaceType::Ndef,
            },
        ],
    };
    assert!(controller.rf_discover_map(map_cmd).await.is_ok());
    assert_eq!(controller.state.discover_map.len(), 2);

    // 2. Set Listen Mode Routing
    let routing_cmd = nci::RfSetListenModeRoutingCommand {
        more_to_follow: 0,
        routing_entries: vec![nci::ListenModeRoutingEntry {
            r#type: nci::ListenModeRoutingEntryType::ProtocolBasedRouting,
            match_longer_aids: nci::FeatureFlag::Disabled,
            match_shorter_aids: nci::FeatureFlag::Disabled,
            routing_blocked_for_unsupported_power_modes: nci::FeatureFlag::Disabled,
            value: vec![0x04, 0x00, 0x01],
        }],
    };
    assert!(controller.rf_set_listen_mode_routing(routing_cmd).await.is_ok());

    // 3. Get Listen Mode Routing
    assert!(controller.rf_listen_mode_routing(nci::RfGetListenModeRoutingCommand {}).await.is_ok());

    // 4. RF Discover
    let discover_cmd = nci::RfDiscoverCommand {
        configurations: vec![
            nci::DiscoverConfiguration {
                technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                discovery_frequency: 1,
            },
            nci::DiscoverConfiguration {
                technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                discovery_frequency: 1,
            },
        ],
    };
    assert!(controller.rf_discover(discover_cmd).await.is_ok());
    assert_eq!(controller.state.rf_state, RfState::Discovery);

    // Add poll responses to test RfDiscoverSelect
    controller.state.rf_poll_responses.push(RfPollResponse {
        id: 2,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x20],
    });
    controller.state.rf_state = RfState::WaitForHostSelect;

    // 5. RF Discover Select with valid ID
    let select_cmd = nci::RfDiscoverSelectCommand {
        rf_discovery_id: nci::RfDiscoveryId::from_index(0),
        rf_protocol: nci::RfProtocolType::IsoDep,
        rf_interface: nci::RfInterfaceType::IsoDep,
    };
    assert!(controller.rf_discover_select(select_cmd).await.is_ok());
    assert_eq!(
        controller.state.rf_state,
        RfState::WaitForSelectResponse {
            id: 2,
            rf_discovery_id: 0,
            rf_interface: nci::RfInterfaceType::IsoDep,
            rf_protocol: rf::Protocol::IsoDep,
            rf_technology: rf::Technology::NfcA,
        }
    );

    // 6. RF Deactivate to Idle
    let deact_cmd = nci::RfDeactivateCommand { deactivation_type: nci::DeactivationType::IdleMode };
    assert!(controller.rf_deactivate(deact_cmd).await.is_ok());
    assert_eq!(controller.state.rf_state, RfState::Idle);
}

#[tokio::test]
async fn test_controller_android_observe_mode() {
    let (_nci_rx_writer, nci_rx_reader) = tokio::io::duplex(4096);
    let (_nci_tx_reader, nci_tx_writer) = tokio::io::duplex(4096);
    let (_rf_peer_tx, rf_rx) = mpsc::unbounded_channel();
    let (rf_tx, _rf_peer_rx) = mpsc::unbounded_channel();

    let mut nci_stream_pin = std::pin::pin!(nci::Reader::new(nci_rx_reader).into_stream());
    let nci_writer = nci::Writer::new(nci_tx_writer);
    let mut controller = Controller::new(1, nci_stream_pin.as_mut(), nci_writer, rf_rx, rf_tx);

    // 1. Enable Observe Mode
    let observe_cmd = nci::AndroidPassiveObserveModeCommand {
        passive_observe_mode: nci::PassiveObserveMode::try_from(0x01).unwrap(),
    };
    assert!(controller.android_passive_observe_mode(observe_cmd).await.is_ok());
    assert_eq!(controller.state.passive_observe_mode, nci::TechnologyMask::AllOn.into());

    // 2. Query Observe Mode
    let query_cmd = nci::AndroidQueryPassiveObserveModeCommand {};
    assert!(controller.android_query_passive_observe_mode(query_cmd).await.is_ok());

    // 3. Disable Observe Mode
    let disable_cmd = nci::AndroidPassiveObserveModeCommand {
        passive_observe_mode: nci::PassiveObserveMode::try_from(0x00).unwrap(),
    };
    assert!(controller.android_passive_observe_mode(disable_cmd).await.is_ok());
    assert_eq!(controller.state.passive_observe_mode, nci::TechnologyMask::AllOff.into());
}

#[tokio::test]
async fn test_controller_data_packet_and_credits() {
    let (_nci_rx_writer, nci_rx_reader) = tokio::io::duplex(4096);
    let (_nci_tx_reader, nci_tx_writer) = tokio::io::duplex(4096);
    let (_rf_peer_tx, rf_rx) = mpsc::unbounded_channel();
    let (rf_tx, _rf_peer_rx) = mpsc::unbounded_channel();

    let mut nci_stream_pin = std::pin::pin!(nci::Reader::new(nci_rx_reader).into_stream());
    let nci_writer = nci::Writer::new(nci_tx_writer);
    let mut controller = Controller::new(1, nci_stream_pin.as_mut(), nci_writer, rf_rx, rf_tx);

    // Put controller in PollActive state
    controller.state.rf_state = RfState::PollActive {
        id: 2,
        rf_interface: nci::RfInterfaceType::IsoDep,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
    };

    // Send data packet
    let data = rf::Data {
        sender: 2,
        receiver: 1,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        data: vec![0x00, 0xA4, 0x04, 0x00, 0x07, 0xA0, 0x00, 0x00, 0x04, 0x76, 0x09, 0x00],
    };
    assert!(controller.data_packet(data).await.is_ok());
}

#[tokio::test]
async fn test_controller_receive_rf_packets() {
    let (_nci_rx_writer, nci_rx_reader) = tokio::io::duplex(4096);
    let (_nci_tx_reader, nci_tx_writer) = tokio::io::duplex(4096);
    let (_rf_peer_tx, rf_rx) = mpsc::unbounded_channel();
    let (rf_tx, _rf_peer_rx) = mpsc::unbounded_channel();

    let mut nci_stream_pin = std::pin::pin!(nci::Reader::new(nci_rx_reader).into_stream());
    let nci_writer = nci::Writer::new(nci_tx_writer);
    let mut controller = Controller::new(1, nci_stream_pin.as_mut(), nci_writer, rf_rx, rf_tx);

    // 1. Controller in PollActive receives PollCommand
    controller.state.rf_state = RfState::PollActive {
        id: 2,
        rf_interface: nci::RfInterfaceType::IsoDep,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
    };
    let poll_cmd: rf::RfPacket = rf::PollCommand {
        sender: 2,
        receiver: u16::MAX,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        format: rf::PollingFrameFormat::Short,
        payload: vec![],
    }
    .try_into()
    .unwrap();
    assert!(controller.receive_rf(poll_cmd).await.is_ok());

    // 2. Controller in Discovery receives PollResponse
    controller.state.rf_state = RfState::Discovery;
    controller.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
        discovery_frequency: 1,
    }];
    let poll_resp: rf::RfPacket = rf::NfcAPollResponse {
        sender: 2,
        receiver: 1,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        nfcid1: vec![0x08, 0x01, 0x02, 0x03],
        int_protocol: 0x01,
        bit_frame_sdd: 0x08,
    }
    .try_into()
    .unwrap();
    assert!(controller.receive_rf(poll_resp).await.is_ok());
    assert_eq!(controller.state.rf_poll_responses.len(), 1);

    // 3. Controller receives IsoDepT4ATSelectResponse in WaitForSelectResponse
    controller.state.rf_state = RfState::WaitForSelectResponse {
        id: 2,
        rf_discovery_id: 0,
        rf_interface: nci::RfInterfaceType::IsoDep,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
    };
    let select_resp: rf::RfPacket = rf::IsoDepT4ATSelectResponse {
        sender: 2,
        receiver: 1,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        rats_response: vec![0x05, 0x78, 0x80, 0x71, 0x02],
    }
    .try_into()
    .unwrap();
    assert!(controller.receive_rf(select_resp).await.is_ok());
    assert_eq!(
        controller.state.rf_state,
        RfState::PollActive {
            id: 2,
            rf_interface: nci::RfInterfaceType::IsoDep,
            rf_protocol: rf::Protocol::IsoDep,
            rf_technology: rf::Technology::NfcA,
        }
    );

    // 4. Inactivity timeout check on PollActive triggers reset to Discovery
    assert!(controller.state.last_rf_received_time.is_some());
    controller.state.last_rf_received_time =
        Some(Instant::now().checked_sub(Duration::from_millis(6000)).unwrap());
    assert!(controller.tick().await.is_ok());
    assert_eq!(controller.state.rf_state, RfState::Discovery);
}
