# server-lifecycle Specification

## Purpose

Manages the full lifecycle of the locally served dsh web process: startup, readiness, termination, and failure handling.
## Requirements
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

### Requirement: Clean termination of the service process tree

When the user exits the application, the client SHALL terminate the dsh process tree it started, so that no orphaned service process keeps running or holds the service port.

#### Scenario: User exits the application
- **WHEN** the user chooses to exit the application
- **THEN** the dsh service process tree is terminated and the service port is released

### Requirement: Crash detection and recovery

The client SHALL detect when the dsh service exits unexpectedly while the application is still running and SHALL present a recovery path to the user.

#### Scenario: Service crashes while application is running
- **WHEN** the dsh service process exits unexpectedly during a session
- **THEN** the client presents a service-stopped page with a restart action and an exit action

#### Scenario: Service dies while window is hidden in tray
- **WHEN** the dsh service exits unexpectedly while the window is minimized to the tray
- **THEN** the client restores the window and presents the service-stopped page

### Requirement: Restart service from close confirmation page

The client SHALL provide a restart action on the close confirmation page that terminates the current dsh process tree, re-runs the complete startup sequence with the current LAN access setting, and navigates to the service UI only after readiness is confirmed.

#### Scenario: Restart succeeds
- **WHEN** the user activates restart on the close confirmation page
- **THEN** the old dsh process tree is terminated, the startup sequence runs again with the current bind address, and the window navigates to the service UI once ready

#### Scenario: Restart fails
- **WHEN** the restarted service does not become ready
- **THEN** the client presents the startup-failure error page with its cause and retry and exit actions

