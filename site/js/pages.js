(function (global) {
  'use strict';

  var install = `
    <div class="doc-main doc-main--solo">
      <h1 class="doc-h1">Install</h1>
      <p class="doc-lede">Get ssm running in a couple of minutes.</p>

      <h2 class="doc-h2">Quick install</h2>
      <p class="doc-p">The install script downloads the right binary for your platform and drops it on your PATH:</p>
      <div class="doc-codeblock"><pre><code>curl -fsSL https://raw.githubusercontent.com/CtrlUserKnown/ssm/main/install.sh | sh</code></pre></div>
      <div class="doc-callout doc-callout--info"><strong>Note:</strong> ssm requires OpenSSH 8.4+ for the SSH_ASKPASS feature. Check your version with <span class="doc-code">ssh -V</span>.</div>

      <h2 class="doc-h2">From source</h2>
      <div class="doc-codeblock"><pre><code>cargo build --release</code></pre></div>
      <p class="doc-p">The binary will be at <span class="doc-code">target/release/ssm</span>.</p>

      <h2 class="doc-h2">Prerequisites</h2>

      <h3 class="doc-h3">Linux</h3>
      <ul class="doc-list">
        <li>A Secret Service daemon (e.g. <span class="doc-code">gnome-keyring</span> or <span class="doc-code">kwallet</span>) for password storage</li>
        <li>OpenSSH 8.4+ (for the stored-password hand-off; no <span class="doc-code">sshpass</span> needed)</li>
        <li>Optional: <span class="doc-code">herdr</span> for the herdr connection mode</li>
        <li>Optional: <span class="doc-code">fprintd</span> (<span class="doc-code">fprintd-verify</span>) for biometric unlock</li>
        <li>Optional: <span class="doc-code">xclip</span> or <span class="doc-code">xsel</span> for clipboard yank support</li>
      </ul>

      <h3 class="doc-h3">macOS</h3>
      <ul class="doc-list">
        <li>Xcode Command Line Tools (<span class="doc-code">xcode-select --install</span>) for the Apple linker and Security.framework</li>
        <li>No Homebrew packages needed &mdash; the native Keychain backend is used instead of Linux Secret Service</li>
        <li>macOS's bundled OpenSSH (9.x on recent releases) is already new enough</li>
      </ul>
      <p class="doc-p">ssm can't be cross-compiled from Linux for macOS (the keychain backend links Security.framework, which needs the macOS SDK) &mdash; it needs a native build on a Mac.</p>

      <h2 class="doc-h2">Updating</h2>
      <p class="doc-p">ssm is a standalone binary, so it updates itself: on launch it checks the GitHub Releases API and shows <span class="doc-code">&#9650; update available</span> in the list when a newer version exists. Press <span class="doc-code">U</span> to open the update view, then <span class="doc-code">a</span> to download and swap the binary in place, then restart ssm.</p>
      <div class="doc-codeblock"><pre><code>update_check = true      # periodically check GitHub Releases for a newer ssm
update_frequency = 1440  # minutes between update checks (1440 = daily)</code></pre></div>
      <div class="doc-callout doc-callout--tip"><strong>Tip:</strong> Installs managed by a package manager (e.g. Homebrew) skip self-update and tell you to update through that manager instead.</div>
    </div>
  `;

  var about = `
    <div class="doc-layout">
      <div class="doc-main">
        <h1 class="doc-h1">About</h1>
        <p class="doc-lede">What ssm is and why it exists.</p>

        <h2 class="doc-h2">Origin</h2>
        <p class="doc-p">ssm started as a subcommand inside dots, a macOS development environment tool. It managed SSH sessions as part of a larger suite. Over time it grew enough features and complexity that it made sense to pull it out into its own binary.</p>
        <p class="doc-p">Now ssm is a standalone tool that anyone can install without needing the rest of dots. The name stands for SSH Session Manager. It does one thing: manage your SSH sessions from a terminal UI. It handles connecting, storing passwords securely, organizing sessions with tags, and probing hosts to see which ones are alive.</p>

        <h2 class="doc-h2">What ssm does</h2>
        <p class="doc-p">ssm provides a rich terminal interface for managing SSH sessions. You can add, edit, and delete sessions through a form-based TUI. Each session stores a name, host, user, port, optional ProxyJump, tags, and optionally a password.</p>
        <p class="doc-p">ssm supports two connection modes: plain SSH and herdr. For plain SSH, it passes the session config to ssh with <span class="doc-code">StrictHostKeyChecking=accept-new</span> so first-time connections work but changed host keys still abort. For herdr, it shells out to system ssh so the same SSH_ASKPASS mechanism supplies the password in both modes.</p>
        <p class="doc-p">The password is the key part. Instead of storing it in a file, ssm puts it in your OS keychain. When you connect to a host that has a stored password, ssm acts as an SSH_ASKPASS helper, serving the password to ssh through a one-time-nonce Unix socket. The password never appears on the command line, in an environment variable, or on disk.</p>

        <h2 class="doc-h2">Security model</h2>
        <p class="doc-p">ssm takes a security-first approach to credential handling. Passwords live in the OS keychain (macOS Keychain or Linux Secret Service via the keyring crate). At connect time, ssm creates a temporary Unix domain socket with 0600 permissions and a random nonce. It tells ssh to use itself as the SSH_ASKPASS helper. The ssh process re-execs ssm, which connects to the socket, presents the nonce, and receives the password. This is serve-once: if auth fails, the helper returns empty instead of looping.</p>
        <p class="doc-p">ssm only answers password prompts. It refuses key passphrase prompts and host key confirmation prompts. Unknown host keys are never auto-accepted; StrictHostKeyChecking is set to accept-new (first connection only).</p>
        <p class="doc-p">There is also an optional biometric gate. When enabled, ssm checks for fingerprint presence via <span class="doc-code">fprintd-verify</span> on Linux before releasing a stored password. On macOS, Touch ID requires a stably code-signed binary and is not wired up yet; enabling it falls back to a plain keychain read with a warning.</p>

        <h2 class="doc-h2">Import and organization</h2>
        <p class="doc-p">ssm can import sessions directly from your <span class="doc-code">~/.ssh/config</span> file. It reads concrete Host blocks (skipping wildcards like <span class="doc-code">Host *</span>) and carries over HostName, Port, User, and ProxyJump directives. Sessions are stored as JSON at <span class="doc-code">~/.config/ssm/sessions.json</span>, but passwords are excluded from this file entirely.</p>
        <p class="doc-p">Tags let you organize sessions into groups. Press <span class="doc-code">T</span> to open a tag picker and filter the list. Search also matches against tags.</p>

        <h2 class="doc-h2">Live probing</h2>
        <p class="doc-p">In the background, ssm runs TCP connect probes on a dedicated thread every few seconds. Each session gets a latency measurement and a color-coded status dot:</p>
        <ul class="doc-list">
          <li><span class="doc-label doc-label--green">green</span> fast (&lt;50ms)</li>
          <li><span class="doc-label doc-label--yellow">yellow</span> moderate (&lt;200ms)</li>
          <li><span class="doc-label doc-label--red">red</span> unreachable</li>
        </ul>
        <p class="doc-p">A small sparkline shows latency history over time. You can toggle probing on or off at runtime.</p>

        <h2 class="doc-h2">Themes</h2>
        <p class="doc-p">ssm ships with 7 built-in themes derived from popular terminal color schemes:</p>
        <ul class="doc-list">
          <li><strong>noir-cat</strong> &mdash; Catppuccin Mocha on neutral gray</li>
          <li><strong>knew-pines</strong> &mdash; Rose Pine inspired</li>
          <li><strong>catppuccin</strong> &mdash; Catppuccin Mocha</li>
          <li><strong>gruvbox</strong> &mdash; Gruvbox dark</li>
          <li><strong>nord</strong> &mdash; Nord</li>
          <li><strong>tokyo-night</strong> &mdash; Tokyo Night</li>
          <li><strong>auto</strong> &mdash; follows your terminal's ANSI palette</li>
        </ul>
        <p class="doc-p">Switch themes live from the TUI with <span class="doc-code">Space</span> &rsaquo; Settings &rsaquo; Theme.</p>
      </div>

      <aside class="doc-aside">
        <div class="doc-aside-card">
          <h4>Links</h4>
          <div class="doc-aside-links">
            <a class="doc-link" href="https://github.com/CtrlUserKnown/ssm" target="_blank" rel="noopener noreferrer">GitHub repository</a>
            <a class="doc-link" href="#docs" data-doc="docs">Documentation</a>
            <a class="doc-link" href="#changelog" data-doc="changelog">Changelog</a>
          </div>
        </div>
        <div class="doc-aside-card">
          <h4>Current version</h4>
          <p class="doc-aside-version">v1.5</p>
        </div>
        <div class="doc-aside-card">
          <h4>Requirements</h4>
          <p>Linux or macOS</p>
          <p>OpenSSH 8.4+ (for SSH_ASKPASS)</p>
          <p>Rust 1.70+ (for building from source)</p>
        </div>
        <div class="doc-aside-card">
          <h4>Stack</h4>
          <div class="doc-aside-tags">
            <span class="doc-label doc-label--red">Rust</span>
            <span class="doc-label doc-label--cyan">ratatui</span>
            <span class="doc-label doc-label--purple">crossterm</span>
            <span class="doc-label doc-label--green">keyring</span>
            <span class="doc-label doc-label--yellow">serde</span>
            <span class="doc-label doc-label--cyan">clap</span>
            <span class="doc-label doc-label--gray">anyhow</span>
          </div>
        </div>
      </aside>
    </div>
  `;

  var docs = `
    <div class="doc-layout">
      <nav class="doc-sidebar" aria-label="Documentation navigation">
        <h4>Getting started</h4>
        <a class="doc-sidebar-link" href="#" data-jump="doc-installation">Installation</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-first-run">First run</a>

        <h4>Usage</h4>
        <a class="doc-sidebar-link" href="#" data-jump="doc-tui">TUI overview</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-keyboard">Keyboard shortcuts</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-cli">CLI options</a>

        <h4>Sessions</h4>
        <a class="doc-sidebar-link" href="#" data-jump="doc-managing">Managing sessions</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-import">SSH config import</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-tags">Tags</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-proxyjump">ProxyJump</a>

        <h4>Security</h4>
        <a class="doc-sidebar-link" href="#" data-jump="doc-passwords">Password storage</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-askpass">SSH_ASKPASS</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-biometric">Biometric unlock</a>

        <h4>Configuration</h4>
        <a class="doc-sidebar-link" href="#" data-jump="doc-config-file">Config file</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-themes">Themes</a>
        <a class="doc-sidebar-link" href="#" data-jump="doc-probing">Probing</a>
      </nav>

      <div class="doc-main" id="doc-scroll-root">
        <h1 class="doc-h1">Documentation</h1>
        <p class="doc-lede">Everything you need to install, configure, and run ssm.</p>

        <section class="doc-section" id="doc-installation">
          <h2 class="doc-h2">Installation</h2>
          <div class="doc-codeblock"><pre><code># Via cargo
cargo install ssm

# From GitHub Releases
# Download the binary for your platform from:
# https://github.com/CtrlUserKnown/ssm/releases</code></pre></div>
          <div class="doc-callout doc-callout--info"><strong>Note:</strong> ssm requires OpenSSH 8.4+ for the SSH_ASKPASS feature. Check your version with <span class="doc-code">ssh -V</span>.</div>
        </section>

        <section class="doc-section" id="doc-first-run">
          <h2 class="doc-h2">First run</h2>
          <p class="doc-p">Run <span class="doc-code">ssm</span> to launch the TUI. On first launch, a config directory is created at <span class="doc-code">~/.config/ssm/</span>. Sessions are stored in <span class="doc-code">sessions.json</span> and preferences in <span class="doc-code">config.toml</span>.</p>
        </section>

        <section class="doc-section" id="doc-tui">
          <h2 class="doc-h2">TUI overview</h2>
          <p class="doc-p">The TUI has several screens:</p>
          <ul class="doc-list">
            <li><strong>List view</strong> (default): Shows all sessions with status dots, host info, tags, and latency sparklines.</li>
            <li><strong>Form view</strong>: Add or edit a session (7 fields: Name, Host, User, Port, ProxyJump, Tags, Password).</li>
            <li><strong>Search</strong>: Filter sessions with <span class="doc-code">/</span>.</li>
            <li><strong>Tag picker</strong>: Filter by tag with <span class="doc-code">T</span>.</li>
            <li><strong>Help</strong>: Press <span class="doc-code">?</span> for the full keybinding reference.</li>
            <li><strong>Confirm delete</strong>: Safety prompt before removing a session.</li>
          </ul>
        </section>

        <section class="doc-section" id="doc-keyboard">
          <h2 class="doc-h2">Keyboard shortcuts</h2>
          <div class="doc-table-wrap">
            <table class="doc-table">
              <thead><tr><th>Key</th><th>Action</th></tr></thead>
              <tbody>
                <tr><td><span class="doc-code">j</span> / <span class="doc-code">k</span></td><td>Move down / up (supports numeric prefixes, e.g. <span class="doc-code">5j</span>)</td></tr>
                <tr><td><span class="doc-code">gg</span> / <span class="doc-code">G</span></td><td>Go to first / last session</td></tr>
                <tr><td><span class="doc-code">Ctrl-d</span> / <span class="doc-code">Ctrl-u</span></td><td>Half-page scroll down / up</td></tr>
                <tr><td><span class="doc-code">Ctrl-f</span> / <span class="doc-code">Ctrl-b</span></td><td>Full-page scroll down / up</td></tr>
                <tr><td><span class="doc-code">Enter</span></td><td>Connect to selected session</td></tr>
                <tr><td><span class="doc-code">a</span></td><td>Add new session</td></tr>
                <tr><td><span class="doc-code">e</span></td><td>Edit selected session</td></tr>
                <tr><td><span class="doc-code">D</span></td><td>Delete selected session (prompts for confirmation)</td></tr>
                <tr><td><span class="doc-code">y</span></td><td>Yank (copy) user@host to clipboard</td></tr>
                <tr><td><span class="doc-code">/</span></td><td>Search / filter sessions (matches tags too)</td></tr>
                <tr><td><span class="doc-code">T</span></td><td>Filter by tag (group view); <span class="doc-code">Esc</span> clears the filter</td></tr>
                <tr><td><span class="doc-code">s</span></td><td>Open settings menu (herdr, probe, biometric, theme)</td></tr>
                <tr><td><span class="doc-code">u</span></td><td>Reload sessions from disk</td></tr>
                <tr><td><span class="doc-code">Space</span></td><td>Open which-key menu (delete, yank, tag filter, import, settings)</td></tr>
                <tr><td><span class="doc-code">?</span></td><td>Toggle help screen</td></tr>
                <tr><td><span class="doc-code">q</span></td><td>Quit</td></tr>
              </tbody>
            </table>
          </div>
        </section>

        <section class="doc-section" id="doc-cli">
          <h2 class="doc-h2">CLI options</h2>
          <div class="doc-table-wrap">
            <table class="doc-table">
              <thead><tr><th>Command</th><th>Description</th></tr></thead>
              <tbody>
                <tr><td><span class="doc-code">ssm</span></td><td>Launch the full-screen TUI</td></tr>
                <tr><td><span class="doc-code">ssm -c USER@HOST[:PORT]</span></td><td>Connect directly to a host</td></tr>
                <tr><td><span class="doc-code">ssm -l</span> / <span class="doc-code">ssm --list</span></td><td>Print saved sessions as a table</td></tr>
                <tr><td><span class="doc-code">ssm --import [PATH]</span></td><td>Import hosts from an ssh_config file (default <span class="doc-code">~/.ssh/config</span>); skips names that already exist</td></tr>
                <tr><td><span class="doc-code">ssm --version</span></td><td>Print version</td></tr>
                <tr><td><span class="doc-code">ssm --help</span></td><td>Print help</td></tr>
              </tbody>
            </table>
          </div>
          <div class="doc-callout doc-callout--info"><strong>Note:</strong> ssm supports two connection modes: plain SSH and herdr. Set <span class="doc-code">use_herdr = true</span> in <span class="doc-code">config.toml</span> to connect via herdr instead of ssh.</div>
        </section>

        <section class="doc-section" id="doc-managing">
          <h2 class="doc-h2">Managing sessions</h2>
          <p class="doc-p">Each session has 7 fields:</p>
          <ul class="doc-list">
            <li><strong>Name</strong>: Display name for the session.</li>
            <li><strong>Host</strong>: Hostname or IP address.</li>
            <li><strong>User</strong>: SSH username.</li>
            <li><strong>Port</strong>: SSH port (default 22).</li>
            <li><strong>ProxyJump</strong>: Optional jump host (e.g., <span class="doc-code">bastion</span> or <span class="doc-code">user@bastion:2222</span>).</li>
            <li><strong>Tags</strong>: Free-form comma or space-separated labels.</li>
            <li><strong>Password</strong>: Optional, stored in OS keychain only.</li>
          </ul>
        </section>

        <section class="doc-section" id="doc-import">
          <h2 class="doc-h2">SSH config import</h2>
          <p class="doc-p">Run <span class="doc-code">ssm --import</span> to import sessions from <span class="doc-code">~/.ssh/config</span>. The import reads concrete Host blocks and carries over HostName, Port, User, and ProxyJump directives. Wildcard blocks (<span class="doc-code">Host *</span>, <span class="doc-code">Host web-*</span>) are skipped. Sessions with duplicate names are not overwritten.</p>
          <div class="doc-codeblock"><pre><code># Import from default location (~/.ssh/config)
ssm --import

# Import from a custom path
ssm --import /path/to/ssh/config</code></pre></div>
        </section>

        <section class="doc-section" id="doc-tags">
          <h2 class="doc-h2">Tags</h2>
          <p class="doc-p">Tags are free-form labels you assign to sessions. In the list view, tags appear as small chips. Press <span class="doc-code">T</span> to open the tag picker and filter the list to a specific tag. Search (<span class="doc-code">/</span>) also matches against tags.</p>
        </section>

        <section class="doc-section" id="doc-proxyjump">
          <h2 class="doc-h2">ProxyJump</h2>
          <p class="doc-p">The ProxyJump field specifies an intermediate host to SSH through. This is passed to ssh as <span class="doc-code">-J &lt;jump&gt;</span>. Examples:</p>
          <div class="doc-codeblock"><pre><code>bastion                  # simple hostname
user@bastion:2222        # with user and port
bastion,internal         # multi-hop, comma-separated</code></pre></div>
          <p class="doc-p">ProxyJump values imported from <span class="doc-code">~/.ssh/config</span> are carried over automatically.</p>
        </section>

        <section class="doc-section" id="doc-passwords">
          <h2 class="doc-h2">Password storage</h2>
          <p class="doc-p">ssm stores passwords in your OS keychain, never in plaintext on disk:</p>
          <ul class="doc-list">
            <li><strong>macOS</strong>: macOS Keychain (via the <span class="doc-code">apple-native</span> keyring backend)</li>
            <li><strong>Linux</strong>: Secret Service API (via <span class="doc-code">secret-service</span> backend, e.g., gnome-keyring)</li>
          </ul>
          <p class="doc-p">The JSON session file (<span class="doc-code">sessions.json</span>) contains all session fields except passwords.</p>
        </section>

        <section class="doc-section" id="doc-askpass">
          <h2 class="doc-h2">SSH_ASKPASS</h2>
          <p class="doc-p">When connecting to a session with a stored password, ssm uses the SSH_ASKPASS mechanism:</p>
          <ol class="doc-list">
            <li>ssm creates a temporary Unix domain socket with 0600 permissions.</li>
            <li>Sets <span class="doc-code">SSH_ASKPASS=/path/to/ssm</span> and <span class="doc-code">SSH_ASKPASS_REQUIRE=force</span>.</li>
            <li>ssh re-execs ssm as the askpass helper.</li>
            <li>The helper connects to the socket, presents a random nonce, and receives the password.</li>
            <li>Serve-once semantics: on auth retry, the helper returns empty.</li>
          </ol>
          <div class="doc-callout doc-callout--warn"><strong>Important:</strong> ssm only answers password prompts. It refuses key passphrase and host key confirmation prompts.</div>
        </section>

        <section class="doc-section" id="doc-biometric">
          <h2 class="doc-h2">Biometric unlock</h2>
          <p class="doc-p">Optional feature, off by default. Enable via <span class="doc-code">Space</span> &gt; Settings &gt; <span class="doc-code">b</span>, or <span class="doc-code">biometric_unlock = true</span> in <span class="doc-code">config.toml</span>. When on, ssm requires a biometric check before revealing a stored password at connect time. Passwords are loaded lazily (only at connect), so the prompt actually gates access.</p>
          <ul class="doc-list">
            <li><strong>Linux</strong>: Uses <span class="doc-code">fprintd-verify</span> &mdash; a fingerprint presence gate in front of the Secret Service release. Not cryptographically bound to the secret.</li>
            <li><strong>macOS</strong>: Touch ID is not wired up yet. A real implementation needs <span class="doc-code">LocalAuthentication</span> and a stably code-signed binary so the Secure Enclave keychain item survives rebuilds. Use <span class="doc-code">scripts/sign-macos.sh</span> with a free self-signed certificate for personal use, or a Developer ID certificate + notarization to distribute. Until it lands, enabling biometric on macOS falls back to a plain keychain read with a warning.</li>
          </ul>
          <div class="doc-callout doc-callout--tip"><strong>Tip:</strong> If biometric is enabled but no verifier is available, ssm warns and proceeds rather than locking you out of your own hosts.</div>
        </section>

        <section class="doc-section" id="doc-config-file">
          <h2 class="doc-h2">Config file</h2>
          <p class="doc-p">Location: <span class="doc-code">~/.config/ssm/config.toml</span></p>
          <div class="doc-codeblock"><pre><code>use_herdr = true
theme = "noir-cat"
probe = true             # background reachability probing + latency in the list
biometric_unlock = false # require a biometric check before revealing a password</code></pre></div>
          <p class="doc-p">Override the config directory with <span class="doc-code">DOTS_SSM_DIR=/path/to/dir</span>.</p>
        </section>

        <section class="doc-section" id="doc-themes">
          <h2 class="doc-h2">Themes</h2>
          <p class="doc-p">ssm ships with 7 built-in themes:</p>
          <ul class="doc-list">
            <li><strong>auto</strong>: Follows terminal ANSI palette</li>
            <li><strong>noir-cat</strong>: Catppuccin Mocha on neutral gray</li>
            <li><strong>knew-pines</strong>: Rose Pine inspired</li>
            <li><strong>catppuccin</strong>: Catppuccin Mocha</li>
            <li><strong>gruvbox</strong>: Gruvbox dark</li>
            <li><strong>nord</strong>: Nord</li>
            <li><strong>tokyo-night</strong>: Tokyo Night</li>
          </ul>
          <p class="doc-p">Switch themes from the TUI: <span class="doc-code">Space</span> &gt; Settings &gt; Theme. Or set in <span class="doc-code">config.toml</span>.</p>
        </section>

        <section class="doc-section" id="doc-probing">
          <h2 class="doc-h2">Probing</h2>
          <p class="doc-p">Background TCP probes run every few seconds on a dedicated thread. Each session gets:</p>
          <ul class="doc-list">
            <li>A color-coded status dot: <span class="doc-label doc-label--green">green</span> (&lt;50ms), <span class="doc-label doc-label--yellow">yellow</span> (&lt;200ms), <span class="doc-label doc-label--red">red</span> (unreachable), gray (not yet probed)</li>
            <li>A latency sparkline showing history</li>
          </ul>
          <p class="doc-p">Toggle probing: <span class="doc-code">Space</span> &gt; Settings &gt; Probe, or set in <span class="doc-code">config.toml</span>.</p>
        </section>
      </div>
    </div>
  `;

  var changelog = `
    <div class="doc-main doc-main--solo">
      <h1 class="doc-h1">Changelog</h1>
      <p class="doc-lede">Release history for ssm.</p>

      <div class="doc-changelog-entry">
        <div class="doc-changelog-version">
          <h2 class="doc-h2">1.5</h2>
          <span class="doc-changelog-date">2026-12-02</span>
        </div>
        <div class="doc-changelog-section">
          <h3 class="doc-h3"><span class="doc-label doc-label--green">Added</span></h3>
          <ul class="doc-list">
            <li>SSH private-key file support, including <span class="doc-code">.pem</span> identities</li>
            <li>Signed self-updates and an installation script for GitHub Release binaries</li>
            <li>In-app update checks with stable and beta release channels</li>
            <li>Hosts-file aliases for saved SSH sessions</li>
          </ul>
        </div>
        <div class="doc-changelog-section">
          <h3 class="doc-h3"><span class="doc-label doc-label--cyan">Changed</span></h3>
          <ul class="doc-list">
            <li>Improved SSH setup, session handling, probing, and release version reporting</li>
            <li>Public release and displayed version format now uses <span class="doc-code">major.minor</span></li>
          </ul>
        </div>
      </div>

      <div class="doc-changelog-entry">
        <div class="doc-changelog-version">
          <h2 class="doc-h2">1.0.0</h2>
          <span class="doc-changelog-date">2026-07-20</span>
        </div>

        <div class="doc-changelog-section">
          <h3 class="doc-h3"><span class="doc-label doc-label--green">Added</span></h3>
          <ul class="doc-list">
            <li>Extracted ssm as a standalone binary from the dots project</li>
            <li>Rich terminal user interface built with ratatui and crossterm</li>
            <li>Session management: add, edit, delete SSH sessions via a TUI form</li>
            <li>Secure password storage using the OS keychain (macOS Keychain, Linux Secret Service)</li>
            <li>SSH_ASKPASS mechanism for zero-exposure password handling</li>
            <li>One-time-nonce Unix domain socket for password delivery</li>
            <li>SSH config import from ~/.ssh/config with wildcard block filtering</li>
            <li>Tags system with comma/space-separated tags and tag-based filtering</li>
            <li>ProxyJump (jump host) support per session</li>
            <li>Live TCP reachability probing with latency sparklines</li>
            <li>Biometric unlock support (fprintd on Linux, Touch ID stub on macOS)</li>
            <li>7 built-in themes: auto, noir-cat, knew-pines, catppuccin, gruvbox, nord, tokyo-night</li>
            <li>Vim-style keybindings with numeric prefix support (e.g. 5j)</li>
            <li>Clipboard yank for user@host (pbcopy, xclip, xsel)</li>
            <li>Direct connect mode via <span class="doc-code">ssm -c user@host[:port]</span></li>
            <li>Session list output via <span class="doc-code">ssm --list</span></li>
            <li>SSH config import via <span class="doc-code">ssm --import</span></li>
            <li>Auto-reload when sessions.json changes externally</li>
            <li>Which-key menu system for settings and theme switching</li>
            <li>Minimum terminal size guard (50x10)</li>
            <li>Integration tests and end-to-end SSH_ASKPASS tests</li>
            <li>CI/CD with GitHub Actions for lint, test, and cross-platform release builds</li>
          </ul>
        </div>

        <div class="doc-changelog-section">
          <h3 class="doc-h3"><span class="doc-label doc-label--cyan">Changed</span></h3>
          <ul class="doc-list">
            <li>Separated from the dots project into its own independent repository and binary</li>
            <li>Configuration directory moved to ~/.config/ssm/</li>
            <li>Session storage uses JSON with passwords excluded from disk (keychain only)</li>
          </ul>
        </div>

        <div class="doc-changelog-section">
          <h3 class="doc-h3"><span class="doc-label doc-label--purple">Security</span></h3>
          <ul class="doc-list">
            <li>Passwords are never stored in plaintext on disk</li>
            <li>Passwords are served via SSH_ASKPASS with one-time-nonce socket protection</li>
            <li>Serve-once semantics prevent brute-force loops on wrong passwords</li>
            <li>Selective prompt answering: only passwords, never key passphrases or host key confirmations</li>
            <li>Automatic migration from legacy JSON that stored plaintext passwords</li>
          </ul>
        </div>
      </div>
    </div>
  `;

  global.SsmPages = { install: install, about: about, docs: docs, changelog: changelog };
})(window);
