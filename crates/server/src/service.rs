// SPDX-License-Identifier: AGPL-3.0-only
use std::path::Path;

/// The service layer is the only place that knows about an OS init system.
/// The core and the HTTP/MCP code never call systemd, launchd or the Windows SCM.
pub fn render(bin: &Path, data: &Path, listen: &str) -> String {
    let bin = bin.display();
    let data = data.display();

    if cfg!(target_os = "macos") {
        return format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dev.arcula.server</string>
  <key>ProgramArguments</key>
  <array>
    <string>{bin}</string><string>serve</string><string>--bind</string><string>{listen}</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict><key>ARCULA_DB</key><string>{data}/arcula.db</string></dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict>
</plist>
"#
        );
    }

    if cfg!(target_os = "windows") {
        // Scribe n'est pas un service Windows : une tâche à l'ouverture de session.
        return format!(
            "$a = New-ScheduledTaskAction -Execute '{bin}' -Argument 'serve --bind {listen}'\r\n$t = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME\r\n$s = New-ScheduledTaskSettingsSet -ExecutionTimeLimit 0 -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries\r\nRegister-ScheduledTask -TaskName Scribe -Action $a -Trigger $t -Settings $s\r\nStart-ScheduledTask -TaskName Scribe\r\n"
        );
    }

    format!(
        r#"[Unit]
Description=Scribe memory server
After=network-online.target

[Service]
Type=simple
User=arcula
Group=arcula
Environment=ARCULA_DB={data}/arcula.db
ExecStart={bin} serve --bind {listen}
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths={data}

[Install]
WantedBy=multi-user.target
"#
    )
}
