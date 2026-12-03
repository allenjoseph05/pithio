import { useState } from "react";

const AGENTS = [
  ["Tool hooks", [
    ["claude-code", "Claude Code", "user"],
    ["codex", "Codex"],
    ["cursor", "Cursor"],
    ["copilot", "GitHub Copilot CLI"],
    ["gemini", "Gemini CLI"],
    ["droid", "Factory Droid"],
    ["devin", "Devin CLI"],
    ["vibe", "Mistral Vibe"],
  ]],
  ["Plugins", [
    ["hermes", "Hermes Agent", "user"],
    ["omp", "Oh My Pi", "user"],
    ["opencode", "OpenCode", "user"],
    ["pi", "Pi", "user"],
  ]],
  ["Project rules", [
    ["aider", "Aider"], ["antigravity", "Antigravity"], ["cline", "Cline"],
    ["continue", "Continue"], ["goose", "Goose"], ["kilocode", "Kilo Code"],
    ["kimi", "Kimi CLI"], ["roo", "Roo Code"], ["windsurf", "Windsurf"],
    ["agents-md", "Generic AGENTS.md"],
  ]],
];

function Command({ command }) {
  const [status, setStatus] = useState("");
  async function copy() {
    try {
      await navigator.clipboard.writeText(command);
      setStatus("Copied");
    } catch {
      setStatus("Select and copy the command above.");
    }
  }
  return <>
    <div className="setup-command">
      <code>{command}</code>
      <button className="btn" type="button" aria-label={`Copy ${command}`} onClick={copy}>
        {status === "Copied" ? "Copied" : "Copy"}
      </button>
    </div>
    <p className={status && status !== "Copied" ? "setup-copy-status" : "sr-only"} role="status">{status}</p>
  </>;
}

export function Setup() {
  const [selected, setSelected] = useState("claude-code");
  const [category, entries] = AGENTS.find(([, agents]) => agents.some(([id]) => id === selected));
  const [id, label, scope] = entries.find(([agent]) => agent === selected);
  const init = `pithio init --agent ${id}`;
  const enable = id === "hermes" ? "hermes plugins enable pithio" : null;
  const next = category === "Project rules"
    ? "Start a new session so the agent can read the project rules. It uses pithio when it follows those rules."
    : id === "codex" ? "Start a new Codex session and review the pithio hook in /hooks."
    : `Restart ${label} to load ${category === "Plugins" ? "the plugin" : "the hook"}.`;
  return <>
    <div className="overview-heading"><h1>Agent setup</h1></div>
    <div className="setup-grid">
      <div className="card setup-picker">
        <label htmlFor="setup-agent">Choose your agent</label>
        <select id="setup-agent" value={selected} onChange={event => setSelected(event.target.value)}>
          {AGENTS.map(([group, agents]) => <optgroup key={group} label={group}>
            {agents.map(([agent, name]) => <option key={agent} value={agent}>{name}</option>)}
          </optgroup>)}
        </select>
        <p>{scope === "user" ? "Applies to every project on this computer. Turn pithio on or off at any time with the switch in the sidebar."
          : `${label} reads its hooks from each project's own folder, so set it up once in every project you use it in: run these commands from that project.`}</p>
      </div>
      <section className="card setup-guide" key={init} aria-labelledby="setup-title">
        <h2 id="setup-title">Set up {label}</h2>
        <ol className="setup-steps">
          <li><div><h3>Preview the changes</h3><Command command={init} /></div></li>
          <li><div><h3>Apply the setup</h3><Command command={`${init} --write`} />
            {enable && <><p>Enable the plugin in Hermes.</p><Command command={enable} /></>}
            <p>{next}</p></div></li>
          <li><div><h3>Check your setup</h3><Command command="pithio doctor" />
            <p>After your agent shortens a tool result, it appears in Activity.</p></div></li>
        </ol>
        <details>
          <summary>Remove this setup</summary>
          {scope !== "user" && <p>Run it from the same project folder.</p>}
          <Command command={`pithio uninstall --agent ${id} --write`} />
        </details>
      </section>
    </div>
  </>;
}
