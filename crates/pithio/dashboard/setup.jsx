import { useState } from "react";

const AGENTS = [
  ["Coding agents", [
    ["claude-code", "Claude Code"],
    ["codex", "Codex"],
    ["cursor", "Cursor"],
    ["copilot", "GitHub Copilot CLI"],
    ["gemini", "Gemini CLI"],
    ["droid", "Factory Droid"],
    ["devin", "Devin CLI"],
    ["vibe", "Mistral Vibe"],
    ["hermes", "Hermes Agent"],
    ["omp", "Oh My Pi"],
    ["opencode", "OpenCode"],
    ["pi", "Pi"],
  ]],
  ["Agents that read project rules", [
    ["aider", "Aider"], ["antigravity", "Antigravity"], ["cline", "Cline"],
    ["continue", "Continue"], ["goose", "Goose"], ["kilocode", "Kilo Code"],
    ["kimi", "Kimi CLI"], ["roo", "Roo Code"], ["windsurf", "Windsurf"],
    ["agents-md", "Any agent that reads AGENTS.md"],
  ]],
];

const RULES = AGENTS[1][1].map(([id]) => id);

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
  const label = AGENTS.flatMap(([, agents]) => agents).find(([id]) => id === selected)[1];
  const rules = RULES.includes(selected);
  const after = selected === "codex" ? "Then open Codex once and approve the pithio hook in /hooks."
    : selected === "hermes" ? "Then run `hermes plugins enable pithio` once."
    : rules ? "It reads the rules in new sessions." : `Then restart ${label}.`;
  return <>
    <div className="overview-heading"><h1>Agent setup</h1></div>
    <div className="setup-grid">
      <section className="card setup-guide" aria-labelledby="setup-all-title">
        <h2 id="setup-all-title">Every agent on this computer</h2>
        <ol className="setup-steps">
          <li><div><h3>Set up</h3><Command command="pithio setup" />
            <p>Finds the coding agents installed here and sets each one up for all of its projects. Restart them afterwards.</p></div></li>
          <li><div><h3>Check</h3><Command command="pithio doctor" />
            <p>After an agent shortens a tool result, it appears in Activity. Turn pithio on or off at any time with the switch in the sidebar.</p></div></li>
        </ol>
        <details>
          <summary>Remove from every agent</summary>
          <Command command="pithio remove" />
        </details>
      </section>
      <section className="card setup-guide" key={selected} aria-labelledby="setup-one-title">
        <h2 id="setup-one-title">One agent</h2>
        <div className="setup-picker">
          <label htmlFor="setup-agent">Choose your agent</label>
          <select id="setup-agent" value={selected} onChange={event => setSelected(event.target.value)}>
            {AGENTS.map(([group, agents]) => <optgroup key={group} label={group}>
              {agents.map(([agent, name]) => <option key={agent} value={agent}>{name}</option>)}
            </optgroup>)}
          </select>
        </div>
        <ol className="setup-steps">
          <li><div><h3>Set up {label}</h3><Command command={`pithio setup ${selected}`} />
            <p>{rules ? `${label} only reads rules inside each project, so run this from each project folder. ${after}`
              : `Applies to all of its projects. ${after}`}</p></div></li>
        </ol>
        <details>
          <summary>Remove from {label}</summary>
          {rules && <p>Run it from the same project folder.</p>}
          <Command command={`pithio remove ${selected}`} />
        </details>
      </section>
    </div>
  </>;
}
