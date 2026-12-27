# Skill Hub

Share one catalog of skills across MCP clients on Windows. Browse a category, read its instructions, then open a skill by URI. The server runs locally and uses Streamable HTTP.

## Install on Windows x64

Run this command in PowerShell to install or reinstall the current release.

```powershell
irm https://raw.githubusercontent.com/kucharskill/SkillHub/main/install.ps1 | iex
```

You can also put [skill-hub.exe](https://github.com/kucharskill/SkillHub/releases/latest/download/skill-hub.exe) in any writable folder. Start the installed copy with:

```powershell
& "$env:LOCALAPPDATA\SkillHub\skill-hub.exe"
```

Open Skill Hub in the Windows notification area. Use **Copy URL** and **Copy token** to configure your MCP client. The default endpoint is `http://127.0.0.1:31323/mcp`. Send the token in the `Authorization` header as `Bearer <token>`. Keep it private. It grants read and administration access. The server rejects requests with an Origin header.

## Read the included skill

1. Call `skills_catalog` with `{}`. The initial catalog lists Browser, Development and Documents.
2. Call `skills_development` with `{}` to see the available entries.
3. Call `skills_read` with the following arguments to read the local Tailwind CSS guide.

```json
{"uri":"skill://skillhub/tailwindcss/SKILL.md"}
```

The guide links to version-specific entries. This release reads local files and previously published files. The eight remote entries in the starter catalog are registrations only. Automatic source synchronization is still in development. On Windows, the server looks for CLI Hub for npm and Composer sources and can download a private copy if needed.

## Manage the catalog

Skill Hub creates `skill-hub.json` beside the executable and stores profile data under `data`. If only a legacy `skillhub.yaml` exists, the server imports it once and leaves the original intact. Later starts use JSON.

Put a local skill in `skills/demo/SKILL.md` beside the executable. Call `add_skill` with the following arguments.

```json
{"id":"demo","source":"./skills/demo","category":"examples"}
```

Call `skills_category` with `{"id":"examples"}` to see the new category. Use `edit_skill` to set the priority to `high`, `medium` (default) or `low`. Setting `hidden` to true keeps an entry accessible by URI while omitting it from category listings. Use `get_skill` to inspect a registration and `delete_skill` to remove it without deleting files.

Use `edit_category` to set a name, description, inline Markdown or the `tool` flag. Removing these settings with `delete_category` keeps assigned skills. Clients that cache tool lists may need to reconnect.

## Settings and updates

Each server start checks for a new executable in the background. The default `updatePath` is `https://api.github.com/repos/kucharskill/SkillHub/releases/latest`. To use a trusted local build, set an absolute path or a path relative to the installed executable. If the file is unavailable, the server checks GitHub and keeps the configured path for the next start. Skill Hub compares SHA-256 digests and verifies the replacement. Failed checks leave the working version in place. Choose **Restart Skill Hub** to apply an update.

Set `httpPort` or pass `--http-port PORT` to change the preferred port. If it is busy, copy the actual URL from the window. Use `--profile-dir PATH` for a separate data directory. Set `profileBackupDir` to save a copy of the JSON configuration on startup. Keep that folder private.

Closing the window hides it. To stop the server, choose **Exit** from the tray menu. For unattended use, start with `--headless` and redirect the output securely. The bearer token goes to stdout and diagnostics go to stderr.
