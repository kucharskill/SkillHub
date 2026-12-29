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

1. Use the summary in your agent instructions if available. Otherwise, call `skills_read` with `{}` to list Browser, Development and Documents.
2. Call `skills_for_development` with `{}` or `skills_read` with `{"path":"development.md"}` to see the available entries.
3. Call `skills_read` with the following arguments to read the local Tailwind CSS guide.

```json
{"path":"skill://skillhub/tailwindcss/SKILL.md"}
```

The guide links to the Tailwind CSS 3 and 4 entries. Allow the first background sync to finish before opening them. For a known short path, call `skills_read` with `{"path":"tailwindcss.md"}` to open the guide directly. Skill Hub converts relative Markdown links to `skill://skillhub/` links as you read each guide. Pass the full link target to `skills_read` exactly as shown, including any `../` segments. For example, `skill://skillhub/artcraft/../photocraft/SKILL.md` opens a sibling guide in the same source without a separate registration. Paths cannot leave the source. The original files stay unchanged. Replace saved `@source` links with the new links from the guide.

### Updating an existing MCP client

Reconnect to refresh the tool list. Replace `skills_catalog({})` with `skills_read({})`. Pass a category or skill as `path`, for example `skills_read({"path":"documents.md"})`. Replace `skills_<category>` with `skills_for_<category>`. The reader works even when the dedicated tool is disabled. Older clients can still use `skills_catalog`, the `uri` argument and saved `skill://skillhub/categories/documents.md` links.

Read catalogs, categories and guides as Markdown in `content[0].text`. Read registration details from `get_skill` in `structuredContent`. Catalog edits return short confirmations with the affected URI. Check `isError` for failures.

## Manage the catalog

Skill Hub creates `skill-hub.json` beside the executable and stores profile data under `data`. If only a legacy `skillhub.yaml` exists, the server imports it once and leaves the original intact. Later starts use JSON.

Put a local skill in `skills/demo/SKILL.md` beside the executable. Call `add_skill` with the following arguments.

```json
{"id":"demo","source":"./skills/demo"}
```

Then call `add_skill` again to publish the guide in a category.

```json
{"id":"examples","type":"category","description":"Choose a sample workflow.","children":["demo"]}
```

Open `skills_read` with `{"path":"examples.md"}`. The same page is available through `skills_for_examples` and `skill://skillhub/examples/SKILL.md`. Set `tool` to `false` on a category to disable its dedicated tool.

Each entry in the `skills` array has a unique ID. Omit `type` for a regular skill. Give a guide a `source`, inline `markdown` or just a list of `children` to generate a guide from their descriptions. Categories can also be empty. A child can belong to multiple categories and guides. List each child once per parent and avoid cycles.

Use `edit_skill` to replace a parent's `children` list or set an entry's priority to `mandatory`, `high`, `medium` (default) or `low`. Removing a skill from every category keeps it readable through its URI and parent guides. Use `get_skill` to inspect its settings. Before calling `delete_skill`, remove references from other guides. Deleting a category leaves its children registered. The category tools `add_category`, `edit_category` and `delete_category` operate on the same entries.

To keep a guide in its parents without publishing a separate native copy, call `edit_skill` with `{"id":"demo","hidden":true}`. The flag applies across all parents. It only controls the native copy. The guide keeps its priority, links and place in the catalog. Set `hidden` to `false` to restore the copy. If you previously used `hidden` to disable a category tool, set `tool` to `false` instead.

### Add local guidance to a skill or category

Set `prepend` to a Markdown string or point it to a UTF-8 Markdown file under `./skills/` beside `skill-hub.json`. For example, pass either of these changes to `edit_skill`.

```json
{"id":"writer","prepend":"Keep the original document and edit a copy."}
```

```json
{"id":"writer","prepend":{"file":"./skills/writer/preferences.md"}}
```

The guidance appears after any YAML frontmatter in full guides, tables of contents, individual sections and native copies. It leaves the source files, section links, line numbers and catalog summary unchanged. Set `prepend` to `null` to remove it.

### Upgrading an existing catalog

Back up `skill-hub.json` before upgrading. At startup Skill Hub converts the old `categories`, `category` and `hidden` settings into category entries with explicit children. Previously hidden entries remain unlisted. If a category shares a skill's ID, the category gets a `category-` prefix and keeps its original URI and tool name through `route`. Use `children` for membership and `hidden` for visibility. Reconnect clients that cache tool schemas. To downgrade, restore the previous executable and configuration together.

## Sync sources

Use a system Git installation for HTTPS repositories (optional `#ref`). For `npm:@playwright/cli` and `composer:laravel/boost`, Skill Hub uses Bun through CLI Hub. It downloads its own copy of CLI Hub if necessary. Composer runs through `php-cli-runtime@latest`. Only configure sources and runtimes you trust.

Automatic checks start in the background and run at most once per 24 hours per remote source. Set `SKILLHUB_DISABLE_AUTO_SYNC=1` to skip automatic source checks. Call `update` with `{}` to force a check, `{"skill":"wordcraft"}` for a skill and its descendants or `{"category":"documents"}` for a category. Each distinct source is checked once per call, including all aliases sharing it. The result summarizes updates and identifies any failed sources by alias.

Skill Hub keeps a full copy of each remote package in the profile, including scripts, templates and binary assets. All aliases for the same source share this copy. Clearing `%TEMP%/skillhub/sources` removes only the working checkout. Skill Hub excludes Git metadata and rejects symbolic links, junctions and special files. It verifies the copy, entry points, fallbacks and relative Markdown links before switching versions. Failed checks leave the working version active. Older versions stay on disk so paths already returned to clients continue to work.

Use `skills_read({"path":"wordcraft.md#toc"})` or `skills_read({"path":"skill://skillhub/wordcraft/SKILL.md#toc"})` to list headings. Follow a returned link such as `wordcraft.md#overview` to read that section and its subsections. A path without a fragment returns the entire document. Existing bare aliases still open the full guide. For a linked file, use a short path such as `demo/references/guide.md#toc` or its full URI. Keep any existing heading fragment when following a link.

For guides with headings and more than 20,000 characters, the catalog suggests `#toc`. Skill Hub generates heading links on demand and adds numeric suffixes for duplicates. The original files stay unchanged.

Both readers report the full document size. For physical files, `Local root` is the directory of the skill entry point and `Local file` is the absolute path of the requested document. A linked document can be outside the entry directory within the same package. Virtual categories have no local paths. Paths refer to the server's filesystem. Save the URI for future use and read it again after updates to get the current path. Skill Hub does not execute skill scripts.

After upgrading from a Markdown-only snapshot, call `update` once or wait for the next successful sync to get the complete files and paths. Local skills are read directly. Some Laravel Boost rules are available only as Blade templates. Skill Hub labels these and returns their text without rendering them.

## Keep a short catalog in agent instructions

Create or choose an existing UTF-8 Markdown file. Call `agent_install` with its absolute path, for example `{"path":"C:/Work/AGENTS.md"}`. This grants Skill Hub permission to keep one section between `<!-- SKILLHUB_START -->` and `<!-- SKILLHUB_END -->` current. Both this section and `skills_read({})` show mandatory skills from the catalog with their descriptions above the categories. Each category lists all its guides by priority, including hidden ones. Each short path can include the guide's children in parentheses, for example `demo.md (helper)`. After a skill helps complete a task, the agent must ask before adding it to the project's `project-skills` list if it is missing. Each bullet records the name, URI, scope and a real example or conditions for use. The list must instruct agents to propose updates or removals for unavailable, unused, outdated or conflicting entries. All changes require your approval. Full skill descriptions and category instructions are available on demand.

The `agentFiles` array stores the supplied paths. Skill Hub watches `skill-hub.json` while running. Five seconds after the last edit, it refreshes registered sections automatically, including when an editor replaces the file or an MCP tool saves it. No catalog request is needed. Invalid settings leave the last applied catalog and sections available until you fix the file. Skill Hub also refreshes sections at startup and after source updates. Skill Hub silently skips missing files and resumes updates on the next refresh after a file returns to its registered path. It does not search for moved files, recreate them or follow filesystem links. To stop updates, remove the path from the array. To register a moved file, call `agent_install` again with the new path.

## Add skills to an agent's native list

Some agents choose skills from their own skills folder and overlook the catalog in agent instructions. To show Skill Hub entries there, call `agent_skills_install` with the absolute path of an existing folder:

```json
{"path":"C:/Users/me/.codex/skills"}
```

For Claude Code, use `C:/Users/me/.claude/skills`. Skill Hub writes one copy per category or direct child with `hidden` omitted or set to `false` as `<skill>/SKILL.md` with its name, a one-sentence description, the full guide and links to related skills. A description names direct children regardless of visibility, for example `Also includes: helper.` The agent can read the guide directly and opens linked skills through Skill Hub.

Skill Hub updates the copies at startup, after settings change and after source updates. Hiding or deleting a skill removes its copy. Your own skills stay unchanged, including one that has the same name as a Skill Hub entry. In that case, Skill Hub reports the conflict and skips the entry.

Copies are marked with `source: skillhub` under `metadata`. Edit the original skill, because the next refresh replaces changes made in a copy. Skill Hub also removes any other Markdown file with this mark from the folder. To keep an edited version, change or remove the mark and rename its folder.

The `agentSkillFolders` array in `skill-hub.json` stores the paths. To stop updates, remove the path from the array, then delete the copies you no longer need.

Codex CLI 0.176 and later shows only skill names by default. To include descriptions, set `omit_skill_descriptions = false` under `[features]` in the Codex `config.toml`.

## Settings and updates

Each server start checks for a new executable in the background. The default `updatePath` is `https://api.github.com/repos/kucharskill/SkillHub/releases/latest`. To use a trusted local build, set an absolute path or a path relative to the installed executable. If the file is unavailable, the server checks GitHub and keeps the configured path for the next start. Skill Hub compares SHA-256 digests and verifies the replacement. Failed checks leave the working version in place. Choose **Restart Skill Hub** to apply an update.

Set `httpPort` or pass `--http-port PORT` to change the preferred port. If it is busy, copy the actual URL from the window. Use `--profile-dir PATH` for a separate data directory. Set `profileBackupDir` to save a copy of the JSON configuration on startup. Keep that folder private.

Closing the window hides it. To stop the server, choose **Exit** from the tray menu. For unattended use, start with `--headless` and redirect the output securely. The bearer token goes to stdout and diagnostics go to stderr.
