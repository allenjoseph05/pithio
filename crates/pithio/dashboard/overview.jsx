import { useState } from "react";
import { createRoot } from "react-dom/client";
import { Setup } from "./setup.jsx";

const DAY = 86400;
const PERIODS = [[1, "Today"], [7, "7 days"], [30, "30 days"], [0, "All time"]];
const SECTIONS = [
  ["overview", "Overview", "M3 3h7v7H3z m11 0h7v7h-7z M3 14h7v7H3z m11 0h7v7h-7z"],
  ["outputs", "Activity", "M3 12h4l3-7 4 14 3-7h4"],
  ["bill", "Usage", "M4 20h16 M7 16v-4 m5 4V8 m5 8V4"],
  ["setup", "Setup", "M4 5h16v14H4z M8 9l3 3-3 3m6 0h3"],
  ["settings", "Settings", "M5 6h7m4 0h3M5 12h3m4 0h7M5 18h10m4 0h1 M12 4v4M8 10v4m7 2v4"],
];
const count = new Intl.NumberFormat("en-US");
const compact = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 });
const empty = () => ({ input: 0, read: 0, saved: 0, outputs: 0, shortened: 0, shortened_input: 0, resent: 0, resent_saved: 0 });
const add = (total, row) => {
  for (const key of Object.keys(total)) total[key] += row[key] ?? 0;
};
const textDate = (time, width = "short") => new Intl.DateTimeFormat("en-US", {
  timeZone: "UTC", month: width, day: "numeric",
}).format(time * 1000);

function sampleHistory(records) {
  const now = Math.floor(Date.now() / 1000);
  const group = size => {
    const groups = new Map();
    for (const r of records) {
      if (size === 3600 && r.t < Math.floor(now / DAY) * DAY) continue;
      const t = Math.floor(r.t / size) * size;
      const key = JSON.stringify([t, r.server]);
      if (!groups.has(key)) groups.set(key, { t, source: r.server, ...empty() });
      const row = groups.get(key);
      row.input += r.in;
      row.read += r.out;
      row.saved += Math.max(0, r.in - r.out);
      row.outputs++;
      row.shortened += Number(r.out < r.in);
      if (r.out < r.in) row.shortened_input += r.in;
    }
    return [...groups.values()];
  };
  return { now, days: group(DAY), hours: group(3600) };
}

function trend(history, days, source) {
  const today = Math.floor(history.now / DAY) * DAY;
  const all = (days === 0 && history.all ? history.all : history.days)
    .filter(row => !source || row.source === source);
  const firstDay = all.reduce((min, row) => Math.min(row.t, min), today);
  const start = days ? today - (days - 1) * DAY : history.all_start ?? firstDay;
  const span = (today - start) / DAY + 1;
  const width = days === 1 ? 3600 : days ? DAY : history.all_width ?? DAY * Math.max(1, Math.ceil(span / 30));
  const end = days === 1 ? Math.floor(history.now / 3600) * 3600 : today;
  const buckets = Array.from({ length: Math.floor((end - start) / width) + 1 }, (_, index) => {
    const t = start + index * width;
    const label = days === 1 ? `${String((t - today) / 3600).padStart(2, "0")}:00` : textDate(t);
    const last = Math.min(t + width - DAY, today);
    const title = days === 1 ? label : width === DAY ? textDate(t, "long") : `${label} – ${textDate(last)}`;
    return { t, label, title, totals: empty() };
  });
  const total = empty();
  for (const row of days === 1 ? history.hours : all) {
    if (row.t < start || row.t > end || (source && row.source !== source)) continue;
    add(total, row);
    add(buckets[Math.floor((row.t - start) / width)].totals, row);
  }
  return { buckets, start, total, unit: days === 1 ? "Hour" : width === DAY ? "Day" : "Period" };
}

function Chart({ model }) {
  const [detail, setDetail] = useState(null);
  const { buckets, total, unit } = model;
  const peak = Math.max(1, ...buckets.map(({ totals }) => Math.max(totals.input, totals.read)));
  const scale = 10 ** Math.floor(Math.log10(peak / 4));
  const step = Math.max(1, [1, 2, 2.5, 5, 10].find(n => n * scale * 4 >= peak) * scale);
  const max = step * 4;
  const selected = Math.min(detail ?? buckets.length - 1, buckets.length - 1);
  const point = buckets[selected];
  const x = i => (i + 0.5) / buckets.length * 100;
  const y = n => 100 - n / max * 100;
  const points = key => buckets.map(({ totals }, i) => [x(i), y(totals[key])]);
  // Horizontal tangents keep the curve within each pair of measurements.
  const line = (values, start = "M") => values.map(([cx, cy], i) => {
    if (i === 0) return `${start}${cx},${cy}`;
    const [px, py] = values[i - 1];
    const mid = (px + cx) / 2;
    return `C${mid},${py} ${mid},${cy} ${cx},${cy}`;
  }).join(" ");
  const original = points("input");
  const read = points("read");
  const tickIndexes = new Set(Array.from({ length: 5 }, (_, i) => Math.round(i * (buckets.length - 1) / 4)));
  const phoneTicks = new Set([0, Math.round((buckets.length - 1) / 2), buckets.length - 1]);
  return <section className="card trend-card" aria-labelledby="trend-title">
    <div className="overview-row chart-head">
      <div><h2 id="trend-title">Tool tokens over time</h2><p className="chart-caption">By {unit.toLowerCase()} · UTC</p></div>
      {total.outputs > 0 && <div className="chart-legend"><span>Original</span><span>Read by agents</span></div>}
    </div>
    {!total.outputs ? <div className="trend-empty">No tool activity in this period.</div> : <>
        <div className="trend-plot" role="group" aria-label="Token usage line chart. Use the arrow keys to explore.">
          <div className="trend-grid" aria-hidden="true">
            {[4, 3, 2, 1, 0].map(tick => <div key={tick}><span>{compact.format(step * tick)}</span></div>)}
          </div>
          <svg className="trend-lines" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
            <defs>
              <linearGradient id="trend-fill" x1="0" x2="0" y1="0" y2="100%" gradientUnits="userSpaceOnUse">
                <stop offset="0" /><stop offset="1" />
              </linearGradient>
            </defs>
            <path className="trend-fill" d={`${line(original)} ${line([...read].reverse(), "L")} Z`} />
            <path className="trend-original" d={line(original)} />
            <path className="trend-read" d={line(read)} />
          </svg>
          <div className="trend-marker" aria-hidden="true" data-single={buckets.length === 1} style={{ left: `${x(selected)}%` }}>
            <i className="trend-original" style={{ top: `${y(point.totals.input)}%` }} />
            <i className="trend-read" style={{ top: `${y(point.totals.read)}%` }} />
            <div className="trend-tooltip" data-align={selected < buckets.length / 2 ? "right" : "left"}>
              <strong>{point.title}</strong>
              <dl>{[["Original", "input"], ["Read", "read"], ["Saved", "saved"]].map(([label, key]) =>
                <div key={key}><dt>{label}</dt><dd>{count.format(point.totals[key])}</dd></div>)}</dl>
            </div>
          </div>
          <div className="trend-points" style={{ "--points": buckets.length }}>
            {buckets.map(({ t, title, totals }, i) => <button key={t} type="button" className={selected === i ? "active" : ""}
              aria-label={`${title}, ${count.format(totals.input)} original, ${count.format(totals.read)} read, ${count.format(totals.saved)} saved`}
              aria-pressed={selected === i} onClick={() => setDetail(i)} onPointerEnter={() => setDetail(i)}
              onFocus={() => setDetail(i)} tabIndex={selected === i ? 0 : -1}
              onKeyDown={event => {
                if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
                event.preventDefault();
                const next = event.key === "Home" ? 0 : event.key === "End" ? buckets.length - 1
                  : Math.max(0, Math.min(buckets.length - 1, i + (event.key === "ArrowRight" ? 1 : -1)));
                event.currentTarget.parentElement.children[next].focus();
              }} />)}
          </div>
        </div>
        <div className="trend-labels" aria-hidden="true" style={{ "--points": buckets.length }}>
          {buckets.map(({ t, label }, i) => <span key={t} data-major={phoneTicks.has(i)}>
            {tickIndexes.has(i) ? label : ""}</span>)}
        </div>
      </>}
  </section>;
}

function Overview({ data, actions }) {
  const [days, setDays] = useState(7);
  const [source, setSource] = useState("");
  if (!data) return <p className="empty" role="status">Loading savings…</p>;
  const history = data.history || sampleHistory(data.records);
  const options = [...new Set((history.all || history.days).map(row => row.source).filter(Boolean))].sort();
  const selectedSource = options.includes(source) ? source : "";
  const chart = trend(history, days, selectedSource);
  const { total } = chart;
  const recent = data.records.filter(r => r.out < r.in && r.t >= chart.start
    && (!selectedSource || r.server === selectedSource)).slice(-4).reverse();
  const metrics = [
    ["Tokens saved", count.format(total.saved),
      total.resent > 0 ? `plus ${count.format(total.resent_saved)} when the proxy sent ${count.format(total.resent)} short ${total.resent === 1 ? "result" : "results"} again` : null],
    ["Average cut when shortened", total.shortened_input ? `${(total.saved / total.shortened_input * 100).toFixed(1)}%` : "—",
      total.shortened > 0 ? `across ${count.format(total.shortened)} shortened outputs` : null],
    ["Overall reduction", total.input ? `${((1 - total.read / total.input) * 100).toFixed(1)}%` : "—",
      total.outputs > 0 ? `${compact.format(total.input)} original tokens` : null],
    ["Outputs shortened", count.format(total.shortened), `of ${count.format(total.outputs)} recorded`],
  ];
  return <>
    <div className="overview-heading">
      <h1>Overview</h1>
      <div className="overview-filters">
        <div className="seg" role="group" aria-label="Period">
          {PERIODS.map(([value, name]) => <button type="button" key={value} aria-pressed={value === days}
            onClick={() => setDays(value)}>{name}</button>)}
        </div>
        <select aria-label="Filter by source" value={selectedSource} onChange={event => setSource(event.target.value)}>
          <option value="">All sources</option>
          {options.map(option => <option value={option} key={option}>{actions.sourceName(option)}</option>)}
        </select>
      </div>
    </div>
    <div className="meter-cards" aria-label="Savings for selected period and source">
      {metrics.map(([label, value, note], i) => <section key={label} className={`card metric ${i === 0 ? "metric-primary" : ""}`}>
        <h2>{label}</h2><strong>{value}</strong>{typeof note === "string" ? <span>{note}</span> : note}
      </section>)}
    </div>
    <Chart key={`${days}:${selectedSource}`} model={chart} />
    <section className="card recent-card">
      <div className="overview-row"><h2>Recent shortened outputs</h2>
        {recent.length > 0 && <button className="link" type="button" onClick={() => actions.navigate("outputs")}>View all outputs →</button>}
      </div>
      {recent.length === 0 && <div className="recent-empty"><p>No shortened outputs in this period.</p>
        {options.length === 0 && <button className="btn primary" type="button" onClick={() => actions.navigate("setup")}>Set up an agent</button>}
      </div>}
      {recent.map((row, i) => <div key={`${row.handle}:${row.t}:${i}`} className="recent-row">
        <div><strong>{actions.kindName(row.method)} · {row.tool}</strong>
          <span>{actions.sourceName(row.server)} · {actions.age(row.t)}</span></div>
        <div className="recent-count">{count.format(row.in - row.out)} tokens saved
          {row.in > 0 && <span className="recent-pct"> (−{Math.round((1 - row.out / row.in) * 100)}%)</span>}</div>
        {row.stored ? <button className="btn" type="button" onClick={() => actions.detail(row)}>Compare</button> :
          <span className="gone-note" title={row.handle ? "The original was deleted when its storage time ended" : "This output was not stored"}>
            {row.handle ? "Original deleted" : "Not stored"}</span>}
      </div>)}
    </section>
  </>;
}

function Navigation({ data, active, actions, connectionLost }) {
  const paused = data?.paused;
  return <div className="nav-layout">
    <button className="wordmark" type="button" onClick={() => actions.navigate("overview")}>
      <img className="wordmark-icon" src="dashboard-mark.svg" alt="" width="31" height="31" />pithio
    </button>
    <nav aria-label="Dashboard">
      {SECTIONS.map(([id, name, icon]) => <button key={id} type="button" aria-current={active === id ? "page" : undefined}
        onClick={() => actions.navigate(id)}><svg className="i" viewBox="0 0 24 24" aria-hidden="true"><path d={icon} /></svg>{name}</button>)}
    </nav>
    <div className="nav-footer">
      {connectionLost ? <span className="connection-bad" role="status">Disconnected</span>
        : <span className="local-note">Local dashboard</span>}
      <div className="nav-controls">
        <button className="switch" type="button" role="switch" aria-checked={!!data && !paused} disabled={!data}
          onClick={() => actions.pause(!paused)}><span className="knob" aria-hidden="true" />
          {paused ? "Paused" : "Shortening on"}</button>
        <button className="iconbtn" type="button" aria-label="Switch between light and dark" onClick={actions.theme}>◐</button>
      </div>
    </div>
  </div>;
}

const overview = createRoot(document.querySelector("#overview-root"));
const navigation = createRoot(document.querySelector("#navigation-root"));
const setup = createRoot(document.querySelector("#setup-root"));
setup.render(<Setup />);
window.renderPithioDashboard = (data, active, actions, connectionLost = false) => {
  overview.render(connectionLost && !data ? null : <Overview data={data} actions={actions} />);
  navigation.render(<Navigation data={data} active={active} actions={actions} connectionLost={connectionLost} />);
};
