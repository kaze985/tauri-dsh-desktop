## MODIFIED Requirements

### Requirement: Port precheck before startup

The client SHALL verify that the service port is free on the address it is about to bind before launching dsh web, and SHALL NOT launch a second service instance when that address and port are already occupied.

#### Scenario: Port is occupied by another program
- **WHEN** the client starts and the bind address and port are already in use by a program that is not this client's dsh service
- **THEN** the client reports a port-occupied error with an explanation and provides an exit action, and does not launch dsh

#### Scenario: Port is free
- **WHEN** the client starts and the bind address and port are free
- **THEN** the client proceeds to launch the dsh service on that address and port

### Requirement: Service startup and readiness

The client SHALL launch the dsh web service on the selected bind address and port and SHALL treat the service as ready only after it accepts connections on that bind address and port; it SHALL NOT present the service UI before readiness is confirmed.

#### Scenario: Service becomes ready within the timeout
- **WHEN** the client launches dsh web and the bind address and port start accepting connections within the readiness timeout
- **THEN** the window navigates to the service UI

#### Scenario: Service does not become ready
- **WHEN** the service fails to launch or the bind address and port do not accept connections within the readiness timeout
- **THEN** the client presents a startup-failure error page with a retry action and an exit action

## ADDED Requirements

### Requirement: Restart service from close confirmation page

The client SHALL provide a restart action on the close confirmation page that terminates the current dsh process tree, re-runs the complete startup sequence with the current LAN access setting, and navigates to the service UI only after readiness is confirmed.

#### Scenario: Restart succeeds
- **WHEN** the user activates restart on the close confirmation page
- **THEN** the old dsh process tree is terminated, the startup sequence runs again with the current bind address, and the window navigates to the service UI once ready

#### Scenario: Restart fails
- **WHEN** the restarted service does not become ready
- **THEN** the client presents the startup-failure error page with its cause and retry and exit actions
