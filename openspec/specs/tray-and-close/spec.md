# tray-and-close Specification

## Purpose

Defines tray presence and the window-close semantics: exit versus minimize-to-tray, with a persistent user choice.
## Requirements
### Requirement: Close dialog with exit and tray options

When the user closes the main window, the client SHALL ask whether to exit the application, minimize the window to the tray, or restart the dsh service, unless the user has previously saved a non-ask choice. The dialog SHALL provide a dismiss control that returns to the main page without exiting or hiding the window, and SHALL show the current LAN access URL with a copy action when LAN access is active.

#### Scenario: Close without remembered choice
- **WHEN** the user closes the window and no close choice has been remembered
- **THEN** the client presents a close confirmation page offering exit, minimize-to-tray, and restart-service actions plus a dismiss control, and applies the chosen action

#### Scenario: Close with remembered choice
- **WHEN** the user closes the window and a close choice has been remembered
- **THEN** the client applies the remembered action without showing the close confirmation page

#### Scenario: Dismiss the close confirmation page
- **WHEN** the user activates the dismiss control on the close confirmation page
- **THEN** the dialog closes without exiting the application, and the window returns to the DSH service UI when the service is alive, or to the service-stopped page otherwise

#### Scenario: Restart from the close confirmation page
- **WHEN** the user activates restart on the close confirmation page
- **THEN** the dsh service is restarted through the full startup sequence and the window returns to the service UI once ready

#### Scenario: LAN URL shown in the dialog
- **WHEN** the close confirmation page is shown while a LAN access URL is available
- **THEN** the page displays that URL and a copy action that writes it to the clipboard

### Requirement: Tray presence and menu

The client SHALL provide a tray icon with a menu containing at least a show-window action and an exit action, and minimizing to the tray SHALL hide the window while the dsh service keeps running.

#### Scenario: Restore window from tray
- **WHEN** the user activates show-window from the tray menu while the window is hidden
- **THEN** the window becomes visible and focused

#### Scenario: Exit from tray
- **WHEN** the user activates exit from the tray menu
- **THEN** the application exits and terminates the dsh service process tree

### Requirement: Persistent close choice

The dialog SHALL offer a remember option that persists the user's choice across application restarts, and the tray menu SHALL provide a way to reset it.

#### Scenario: Remember and reset
- **WHEN** the user selects the remember option in the close dialog, the choice persists across restarts; **WHEN** the user later resets it from the tray menu
- **THEN** the next window close shows the dialog again

### Requirement: Tray LAN access and copy-address actions

The tray menu SHALL include a checkable LAN access item that reflects the persisted LAN access setting, and a copy-LAN-address item.

#### Scenario: Toggle LAN access from the tray
- **WHEN** the user toggles the LAN access item in the tray menu
- **THEN** the client persists the new setting and restarts the dsh service to apply the new bind address

#### Scenario: Copy LAN address from the tray
- **WHEN** the user activates the copy-LAN-address item while a LAN access URL is available
- **THEN** the full tokenized LAN access URL is written to the clipboard

