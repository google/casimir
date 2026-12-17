# Casimir

## Introduction

Casimir aims to provide virtual tag discovery and emulation for NFC
applications, in order to unlock NFC capability in various testing
contexes.

Casimir includes a virtual NFCC implementation, and internally emulates
RF communications between multiple connected hosts. Cf the RF packets
specification in `src/rf_packets.pdl`.

## Usage

### Standalone

Casimir may be built and run as a standalone server.

```
Usage: casimir [--nci-port <nci-port>] [--rf-port <rf-port>]

Nfc emulator.

Options:
  --nci-port        configure the TCP port for the NCI server.
  --rf-port         configure the TCP port for the RF server.
  --help            display usage information
```

### Cuttlefish

Cuttlefish runs casimir as a host service for emulating the NFC chipset inside
the Android phone. The port numbers for a *local instance* can be obtained from
the instance number:

- `nci_port` is `7100 + instance_num - 1`
- `rf_port` is `8100 + instance_num - 1`

### Tests

The script `scripts/t4at.py` may be used to emulate a Type 4-A Tag device on
the RF port, in either listen or poll mode.

```
usage: t4at.py [-h] [--address ADDRESS] [--rf-port RF_PORT] [--mode {poll,listen}

options:
  -h, --help            show this help message and exit
  --address ADDRESS     Select the casimir server address
  --rf-port RF_PORT     Select the casimir TCP RF port
  --mode {poll,listen}  Select the tag mode
```

To run a basic tag detection test on Cuttlefish:

```bash
# Start the cuttlefish instance (numbered 1)
# Wait for NFC start up.
launch_cvd

# Create a tag device connected to the casimir instance.
cd $ANDROID_TOP/packages/modules/Nfc/libnfc-nci/tools/casimir
./scripts/t4at.py --rf-port 8100 --mode listen
```

## Supported features

Casimir currently supports a subset of the NFC features described in the
following technical specification documents:

- `[NCI]` NFC Controller Interface Technical Specification Version 2.2
- `[DIGITAL]` Digital Protocol Technical Specification Version 2.3
- `[ACTIVITY]` Activity Technical Specification Version 2.2

**Supported technologies:** `NFC_A`<br>
**Supported protocols:** `ISO_DEP`, `NFC_DEP`<br>
**Supported RF interfaces:** `ISO_DEP`, `NFC_DEP`

### NCI Commands

#### Core management

| Command | Status | Notes |
| --- | --- | --- |
| `CORE_RESET_CMD`<br>`CORE_RESET_RSP`<br>`CORE_RESET_NTF` | Completed | |
| `CORE_INIT_CMD`<br>`CORE_INIT_RSP` | Completed | To be defined: number and type of RF interfaces. It seems that the mandated default is 1 : frame RF interface. To be defined: default configuration for the NFCC, best is to get one from a real phone NCI trace. |
| `CORE_SET_CONFIG_CMD`<br>`CORE_SET_CONFIG_RSP` | Completed | The configuration is saved but currently unused. Basic validation is implemented. |
| `CORE_GET_CONFIG_CMD`<br>`CORE_GET_CONFIG_RSP` | Completed | |
| `CORE_CONN_CREATE_CMD`<br>`CORE_CONN_CREATE_RSP` | Completed | |
| `CORE_CONN_CLOSE_CMD`<br>`CORE_CONN_CLOSE_RSP` | Completed | |
| `CORE_CONN_CREDITS_NTF` | Completed | |
| `CORE_GENERIC_ERROR_NTF`<br>`CORE_INTERFACE_ERROR_NTF` | Not started | Unused in the implementation so far |
| `CORE_SET_POWER_SUB_STATE_CMD`<br>`CORE_SET_POWER_SUB_STATE_RSP` | Completed | |

#### RF management

| Command | Status | Notes |
| --- | --- | --- |
| `RF_DISCOVER_MAP_CMD`<br>`RF_DISCOVER_MAP_RSP` | Completed | |
| `RF_SET_LISTEN_MODE_ROUTING_CMD`<br>`RF_SET_LISTEN_MODE_ROUTING_RSP` | In progress | Supports AID and ISO-DEP protocol routing |
| `RF_GET_LISTEN_MODE_ROUTING_CMD`<br>`RF_GET_LISTEN_MODE_ROUTING_RSP`<br>`RF_GET_LISTEN_MODE_ROUTING_NTF` | In progress | Returns entries in RSP instead of NTF |
| `RF_DISCOVER_CMD`<br>`RF_DISCOVER_RSP`<br>`RF_DISCOVER_NTF` | Completed | |
| `RF_DISCOVER_SELECT_CMD`<br>`RF_DISCOVER_SELECT_RSP` | In progress | Missing protocol and interface combinations |
| `RF_INTF_ACTIVATED_NTF` | Completed | |
| `RF_DEACTIVATE_CMD`<br>`RF_DEACTIVATE_RSP`<br>`RF_DEACTIVATE_NTF` | In progress | |
| `RF_FIELD_INFO_NTF` | Completed | |
| `RF_T3T_POLLING_CMD`<br>`RF_T3T_POLLING_RSP`<br>`RF_T3T_POLLING_NTF` | Not started | |
| `RF_NFCEE_ACTION_NTF` | Not started | |
| `RF_NFCEE_DISCOVERY_REQ_NTF` | Completed | |
| `RF_PARAMETER_UPDATE_CMD`<br>`RF_PARAMETER_UPDATE_RSP` | Not started | |
| `RF_INTF_EXT_START_CMD`<br>`RF_INTF_EXT_START_RSP` | Not started | |
| `RF_INTF_EXT_STOP_CMD`<br>`RF_INTF_EXT_STOP_RSP` | Not started | |
| `RF_EXT_AGG_ABORT_CMD`<br>`RF_EXT_AGG_ABORT_RSP` | Not started | |
| `RF_NDEF_ABORT_CMD`<br>`RF_NDEF_ABORT_RSP` | Not started | |
| `RF_ISO_DEP_NAK_PRESENCE_CMD`<br>`RF_ISO_DEP_NAK_PRESENCE_RSP`<br>`RF_ISO_DEP_NAK_PRESENCE_NTF` | Not started | |
| `RF_SET_FORCED_NFCEE_ROUTING_CMD`<br>`RF_SET_FORCED_NFCEE_ROUTING_RSP` | Not started | |

#### NFCEE management

| Command | Status | Notes |
| --- | --- | --- |
| `NFCEE_DISCOVER_CMD`<br>`NFCEE_DISCOVER_RSP`<br>`NFCEE_DISCOVER_NTF` | In progress | Implemented discovery for one NFCEE (eSE (ST)) reproducing the configuration found on Pixel7 devices. |
| `NFCEE_MODE_SET_CMD`<br>`NFCEE_MODE_SET_RSP`<br>`NFCEE_MODE_SET_NTF` | Completed | |
| `NFCEE_STATUS_NTF` | Not started | |
| `NFCEE_POWER_AND_LINK_CNTRL_CMD`<br>`NFCEE_POWER_AND_LINK_CNTRL_RSP` | Not started | |
