# lan-access Specification

## Purpose
Exposes the DSH Web UI to other devices on the same local network by binding the dsh web service to the machine's LAN IPv4 address, exposing a persistent toggle, and surfacing the tokenized LAN access URL for sharing.
## Requirements
### Requirement: LAN access defaults to enabled and persists

The client SHALL enable LAN access by default and SHALL persist the user's LAN access choice across application restarts.

#### Scenario: First launch with a usable LAN address
- **WHEN** the client launches with LAN access enabled and a usable LAN IPv4 address is available
- **THEN** the dsh web service is bound to that LAN IPv4 address on the service port

#### Scenario: LAN access disabled
- **WHEN** LAN access is disabled in the persisted preferences
- **THEN** the dsh web service is bound to 127.0.0.1 on the service port

#### Scenario: No usable LAN address
- **WHEN** the client launches with LAN access enabled but no usable LAN IPv4 address exists
- **THEN** the client falls back to binding the dsh web service to 127.0.0.1 on the service port and startup still proceeds

### Requirement: Bind address applied to the dsh web profile

The client SHALL apply the selected bind address and service port to the dsh web profile configuration (`~/.dsh/profiles/web/cordis.patch.yml`, or the profile under the configured DSH home) before launching the service, and SHALL ensure the running dsh web service listens on that address and port even when the profile previously pinned a different host or port. When the profile configuration cannot be read or written, the client SHALL fall back to an equivalent per-launch override.

#### Scenario: Stale profile pin is replaced
- **WHEN** the dsh web profile previously pinned host 127.0.0.1 (the leftover remote-web-ui lan-bind block) and LAN access is enabled with a usable LAN IPv4 address
- **THEN** the profile's webserver host is updated to the LAN IPv4 address and the running dsh web service listens on that LAN IPv4 address and the service port, not on 127.0.0.1

#### Scenario: Profile cannot be written
- **WHEN** the dsh web profile configuration is missing or not writable
- **THEN** the client still launches dsh web with an effective bind address equal to the selected address by passing a per-launch override

### Requirement: Tokenized LAN access URL

The client SHALL derive the LAN access URL from the authenticated URL printed by dsh for the current run by replacing the host with the bound LAN IPv4 address while preserving the port, path, and token query. The client SHALL NOT present a LAN access URL when LAN access is inactive or fell back to loopback.

#### Scenario: LAN URL available
- **WHEN** the service is ready and bound to a LAN IPv4 address
- **THEN** the LAN access URL has the form `http://<lan-ip>:<port>/?token=<token>` using the token printed by dsh for this run

#### Scenario: Loopback fallback active
- **WHEN** the service is bound to 127.0.0.1 because LAN access is disabled or no LAN IPv4 address is available
- **THEN** the client offers no LAN access URL

### Requirement: Toggling LAN access applies by restarting the service

The client SHALL apply a LAN access switch change by persisting the new choice and restarting the dsh web service so the new bind address takes effect.

#### Scenario: User disables LAN access
- **WHEN** the user turns LAN access off
- **THEN** the preference is persisted, the dsh service is restarted to bind 127.0.0.1, and the LAN access URL is cleared

#### Scenario: User enables LAN access
- **WHEN** the user turns LAN access on
- **THEN** the preference is persisted, the dsh service is restarted to bind the LAN IPv4 address, and the LAN access URL becomes available after readiness

### Requirement: Copy LAN access URL

The client SHALL provide an action to copy the current LAN access URL to the clipboard from both the close confirmation page and the tray menu.

#### Scenario: Copy with LAN URL available
- **WHEN** the user activates copy on the close confirmation page or in the tray menu while a LAN access URL is available
- **THEN** the full tokenized LAN access URL is written to the clipboard

#### Scenario: Copy with no LAN URL
- **WHEN** the user activates the tray copy action while no LAN access URL is available
- **THEN** the client tells the user that no LAN address is available and leaves the clipboard unchanged

