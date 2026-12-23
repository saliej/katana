#!/usr/bin/env node
/**
 * Katana icon system — zero-dependency generator.
 * Run: node build.mjs
 *
 * Outputs:
 *   icons/*.svg          standalone 24px UI icons (currentColor)
 *   katana-sprite.svg    <symbol> sprite
 *   katana-mark.svg      compact brand mark (fixed colours)
 *   katana-app-icon.svg  1024px app icon
 *   preview.svg          contact sheet / spec card
 *   icons.json           metadata
 */

import { mkdir, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const ROOT = dirname(fileURLToPath(import.meta.url));
const OUT = join(ROOT, "icons");
const INK = "#0B0E14";
const PAPER = "#F2F4F8";
const VERMILION = "#E5484D";

const dot = (x, y, r = 1.85) =>
  `<circle cx="${x}" cy="${y}" r="${r}" fill="currentColor" stroke="none"/>`;

const icons = [
  {
    name: "branch",
    label: "Branch",
    keywords: ["fork", "checkout", "head"],
    body: [
      `<path d="M6.2 20.2V5.8"/>`,
      `<path d="M6.2 12.4c0-3.3 2.7-5.7 5.9-5.7h6.1"/>`,
      dot(6.2, 20.2),
      dot(6.2, 5.8),
      dot(18.2, 6.7),
    ].join(""),
  },
  {
    name: "commit",
    label: "Commit",
    keywords: ["snapshot", "node", "revision"],
    body: [
      `<path d="M12 3.1v4.6M12 16.3v4.6"/>`,
      `<circle cx="12" cy="12" r="4.3"/>`,
    ].join(""),
  },
  {
    name: "merge",
    label: "Merge",
    keywords: ["join", "combine", "integration"],
    body: [
      `<path d="M5.8 4.3v3.2c0 5.5 2.9 9.9 6.4 9.9H19"/>`,
      `<path d="M18.2 4.3v3.1c0 4.8-2.6 8.2-6 10"/>`,
      dot(5.8, 4.3),
      dot(18.2, 4.3),
      dot(12.2, 17.4),
    ].join(""),
  },
  {
    name: "pull-request",
    label: "Pull request",
    keywords: ["proposal", "review", "merge request"],
    body: [
      `<path d="M6.2 18.4V5.6"/>`,
      `<path d="M17.8 18.4v-8.2a4 4 0 0 0-4-4h-1"/>`,
      `<path d="M12.8 4 10.2 6.2 12.8 8.4"/>`,
      dot(6.2, 18.4),
      dot(6.2, 5.6),
      dot(17.8, 18.4),
    ].join(""),
  },
  {
    name: "diff",
    label: "Diff",
    keywords: ["changes", "patch", "compare"],
    body: [
      `<path d="M9.6 3.9 10.7 20.1H5.4c-.8 0-1.4-.6-1.4-1.4V5.3c0-.8.6-1.4 1.4-1.4h4.2Z"/>`,
      `<path d="M14.4 3.9 13.3 20.1h5.3c.8 0 1.4-.6 1.4-1.4V5.3c0-.8-.6-1.4-1.4-1.4h-4.2Z"/>`,
      `<path d="M6 11.3h2.8M7.4 9.9v2.8"/>`,
      `<path d="M15.2 11.3h2.8"/>`,
    ].join(""),
  },
  {
    name: "history",
    label: "History",
    keywords: ["log", "timeline", "reflog"],
    body: [
      `<path d="M3.7 12a8.3 8.3 0 1 0 2.4-5.9"/>`,
      `<path d="M3.2 4.5v4.2h4.2"/>`,
      `<path d="M12 7.7V12l3.5 2.1"/>`,
      dot(12, 12, 1.1),
    ].join(""),
  },
  {
    name: "tag",
    label: "Tag",
    keywords: ["release", "version", "label"],
    body: [
      `<path d="M12.35 3.99 11.3 3.46H5.75c-1.06 0-1.85.8-1.85 1.85v5.55c0 .53.18.97.53 1.32l7.39 7.39c.79.79 2.02.79 2.81 0l5.37-5.37c.79-.79.79-2.02 0-2.81l-7.66-7.39Z"/>`,
      dot(8.2, 8.2, 0.95),
    ].join(""),
  },
  {
    name: "stash",
    label: "Stash",
    keywords: ["shelve", "park", "layers"],
    body: [
      `<path d="m12 3.5 8.3 4.5-8.3 4.5-8.3-4.5L12 3.5Z"/>`,
      `<path d="m3.7 12 8.3 4.5 8.3-4.5"/>`,
      `<path d="m3.7 15.8 8.3 4.5 8.3-4.5"/>`,
    ].join(""),
  },
  {
    name: "remote",
    label: "Remote",
    keywords: ["cloud", "origin", "upstream"],
    body: [
      `<path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z"/>`,
      dot(12, 12.7, 1.9),
    ].join(""),
  },
  {
    name: "push",
    label: "Push",
    keywords: ["upload", "publish", "send"],
    body: [
      `<path d="M12 20.2V3.9"/>`,
      `<path d="m7.1 8.8 4.9-4.9 4.9 4.9"/>`,
      `<path d="M5.2 20.4h13.6"/>`,
    ].join(""),
  },
  {
    name: "pull",
    label: "Pull",
    keywords: ["download", "fetch", "receive"],
    body: [
      `<path d="M12 4.2v13.6"/>`,
      `<path d="m7.1 13.1 4.9 4.8 4.9-4.8"/>`,
      `<path d="M5.2 20.4h13.6"/>`,
    ].join(""),
  },
  {
    name: "conflict",
    label: "Conflict",
    keywords: ["crossed swords", "warning", "resolve"],
    body: [
      `<path d="M4.3 4.3 16.2 16.2"/>`,
      `<path d="M19.7 4.3 7.8 16.2"/>`,
      `<path d="M16.2 16.2 19.4 19.4" stroke-width="2.6"/>`,
      `<path d="M7.8 16.2 4.6 19.4" stroke-width="2.6"/>`,
      `<path d="m14.7 17.7 3-3" stroke-width="2.2"/>`,
      `<path d="m9.3 17.7-3-3" stroke-width="2.2"/>`,
    ].join(""),
  },
  {
    name: "repository",
    label: "Repository",
    keywords: ["repo", "project", "book"],
    body: [
      `<path d="M12 6.2c-2.2-1.5-4.6-1.9-7.2-1.3v13.4c2.6-.6 5-.2 7.2 1.3 2.2-1.5 4.6-1.9 7.2-1.3V4.9c-2.6-.6-5-.2-7.2 1.3Z"/>`,
      `<path d="M12 6.2v13.4"/>`,
    ].join(""),
  },
  {
    name: "issue",
    label: "Issue",
    keywords: ["bug", "ticket", "task"],
    body: [
      `<circle cx="12" cy="12" r="8.4"/>`,
      `<path d="M12 7.4v5.4"/>`,
      dot(12, 16.2, 1.05),
    ].join(""),
  },
];

const STROKE =
  'stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"';

function iconSvg(icon, { width = 24, title = true } = {}) {
  const label = `Katana — ${icon.label}`;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${width}" viewBox="0 0 24 24" fill="none"${title ? ` role="img" aria-label="${label}"` : ""}>
${title ? `  <title>${label}</title>\n` : ""}  <g ${STROKE}>
    ${icon.body}
  </g>
</svg>
`;
}

/* ---------------------------------------------------------------- app icon */

function appIcon({ bg = true, size = 1024 } = {}) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 1024 1024" fill="none" role="img" aria-label="Katana app icon">
  <defs>
    <linearGradient id="bg" x1="160" y1="96" x2="880" y2="944" gradientUnits="userSpaceOnUse">
      <stop stop-color="#151B26"/>
      <stop offset="1" stop-color="#07090D"/>
    </linearGradient>
    <radialGradient id="sun" cx="0" cy="0" r="1" gradientTransform="translate(440 410) rotate(52) scale(360)" gradientUnits="userSpaceOnUse">
      <stop stop-color="#F05254"/>
      <stop offset="1" stop-color="#C42F3A"/>
    </radialGradient>
    <linearGradient id="blade" x1="330" y1="700" x2="748" y2="286" gradientUnits="userSpaceOnUse">
      <stop stop-color="#D8D2C6"/>
      <stop offset=".35" stop-color="#FBF8F1"/>
      <stop offset="1" stop-color="#FFFFFF"/>
    </linearGradient>
    <linearGradient id="guard" x1="300" y1="700" x2="430" y2="570" gradientUnits="userSpaceOnUse">
      <stop stop-color="#CFC8BA"/>
      <stop offset="1" stop-color="#F4F0E7"/>
    </linearGradient>
    <filter id="shadow" x="-20%" y="-20%" width="140%" height="140%">
      <feDropShadow dx="0" dy="18" stdDeviation="24" flood-color="#000" flood-opacity=".35"/>
    </filter>
  </defs>

  ${bg ? `<rect width="1024" height="1024" rx="224" fill="url(#bg)"/>` : ""}
  ${bg ? `<rect x="1" y="1" width="1022" height="1022" rx="223" stroke="#FFFFFF" stroke-opacity=".06" stroke-width="2"/>` : ""}

  <circle cx="500" cy="502" r="250" fill="url(#sun)"/>
  <circle cx="500" cy="502" r="250" stroke="#FFFFFF" stroke-opacity=".08" stroke-width="3"/>

  <!-- the blade cuts a clean gap through the sun -->
  <path d="M342 672C456 594 586 486 742 292" stroke="${bg ? "#0A0D13" : "#000000"}" stroke-width="82" stroke-linecap="butt"/>
  <path d="M342 672C456 594 586 486 742 292L756 278C648 386 516 508 320 726Z" fill="url(#blade)"/>

  <!-- handle -->
  <path d="M356 663 292 727" stroke="#080B10" stroke-width="84" stroke-linecap="round"/>
  <path d="M356 663 292 727" stroke="#454D5C" stroke-width="58" stroke-linecap="round"/>
  <path d="M338 681 312 707" stroke="#D8D2C6" stroke-opacity=".22" stroke-width="7" stroke-linecap="round"/>

  <!-- tsuba: a guard disc, turned across the blade -->
  <ellipse cx="356" cy="663" rx="65" ry="21" transform="rotate(45 356 663)" fill="#0A0D13" stroke="#0A0D13" stroke-width="20"/>
  <ellipse cx="356" cy="663" rx="65" ry="21" transform="rotate(45 356 663)" fill="url(#guard)" stroke="#0A0D13" stroke-width="7"/>
</svg>
`;
}

/* ------------------------------------------------------------------- mark */

function markSvg(size = 24) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" role="img" aria-label="Katana">
  <circle cx="12" cy="11.6" r="9.1" fill="${VERMILION}"/>
  <path d="M5.4 18.7c2.5-1.2 4.9-3 6.9-5 1.7-1.7 3.1-3.5 4.3-5.4" stroke="${INK}" stroke-width="4.2" stroke-linecap="round"/>
  <path d="M5.4 18.7c2.5-1.2 4.9-3 6.9-5 1.7-1.7 3.1-3.5 4.3-5.4" stroke="${PAPER}" stroke-width="2.4" stroke-linecap="round"/>
  <path d="m6.7 15 2.6 2.6" stroke="${INK}" stroke-width="3.4" stroke-linecap="round"/>
  <path d="m6.7 15 2.6 2.6" stroke="#CFC8BA" stroke-width="1.8" stroke-linecap="round"/>
</svg>
`;
}

/* ---------------------------------------------------------------- preview */

const P = { w: 1680, h: 1050 };

function previewSvg() {
  const cols = 5;
  const cellW = 198;
  const cellH = 176;
  const gx = 604;
  const gy = 196;
  const tile = 112;

  const cells = icons
    .map((icon, i) => {
      const cx = gx + (i % cols) * cellW;
      const cy = gy + Math.floor(i / cols) * cellH;
      return `  <g>
    <rect x="${cx}" y="${cy}" width="${tile}" height="${tile}" rx="24" fill="#101521" stroke="#1C2433"/>
    <g transform="translate(${cx + (tile - 64) / 2} ${cy + (tile - 64) / 2}) scale(2.6667)" color="${PAPER}" stroke="${PAPER}" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" fill="none">
      ${icon.body}
    </g>
    <text x="${cx}" y="${cy + tile + 28}" fill="#A7B0C2" font-family="Fira Sans" font-size="15" letter-spacing="1.6">${icon.label.toUpperCase()}</text>
    <text x="${cx}" y="${cy + tile + 48}" fill="#555F73" font-family="Fira Sans" font-size="12.5">${icon.name}.svg</text>
  </g>`;
    })
    .join("\n");

  return `<svg xmlns="http://www.w3.org/2000/svg" width="${P.w}" height="${P.h}" viewBox="0 0 ${P.w} ${P.h}" fill="none">
  <defs>
    <linearGradient id="sheet" x1="0" y1="0" x2="1680" y2="1050" gradientUnits="userSpaceOnUse">
      <stop stop-color="#0C1018"/>
      <stop offset="1" stop-color="#07090D"/>
    </linearGradient>
    <linearGradient id="accentline" x1="0" y1="0" x2="464" y2="0" gradientUnits="userSpaceOnUse">
      <stop stop-color="${VERMILION}"/>
      <stop offset="1" stop-color="${VERMILION}" stop-opacity="0"/>
    </linearGradient>
    <filter id="glow" x="-40%" y="-40%" width="180%" height="180%">
      <feGaussianBlur stdDeviation="36"/>
    </filter>
  </defs>

  <rect width="${P.w}" height="${P.h}" fill="url(#sheet)"/>
  <circle cx="1160" cy="60" r="320" fill="${VERMILION}" fill-opacity=".05" filter="url(#glow)"/>

  <g font-family="Fira Sans" fill="#F2F4F8">
    <rect x="80" y="70" width="28" height="6" fill="${VERMILION}"/>
    <text x="80" y="126" font-size="54" font-weight="600" letter-spacing="5">KATANA</text>
    <text x="82" y="158" fill="#7D879B" font-size="14.5" letter-spacing="4.4">GIT ICON SYSTEM / 14 GLYPHS</text>

    <text x="1560" y="100" fill="#6F7A8E" font-size="13" letter-spacing="2.6" text-anchor="end">V1.0</text>
    <text x="1560" y="124" fill="#6F7A8E" font-size="13" letter-spacing="2.6" text-anchor="end">24 × 24 GRID</text>
    <line x1="80" y1="180" x2="1600" y2="180" stroke="#1A2230"/>
    <line x1="80" y1="180" x2="544" y2="180" stroke="url(#accentline)" stroke-width="2"/>

    <text x="80" y="226" fill="#7D879B" font-size="12.5" letter-spacing="3">APP ICON</text>
    <g transform="translate(80 248)" filter="url(#glow)" opacity=".35">
      <rect width="360" height="360" rx="79" fill="${VERMILION}"/>
    </g>
  </g>

  <g transform="translate(80 248) scale(0.3515625)">
    ${appIcon({ bg: true }).replace(/^<svg[^>]*>/, "").replace(/<\/svg>\s*$/, "")}
  </g>

  <g font-family="Fira Sans">
    <text x="80" y="664" fill="#F2F4F8" font-size="20" font-weight="500">A blade through the graph.</text>
    <text x="80" y="690" fill="#7D879B" font-size="14.5">Vermilion sun, washi-white edge, ink guard.</text>

    <text x="80" y="748" fill="#6F7A8E" font-size="11.5" letter-spacing="3">PALETTE</text>
    <circle cx="90" cy="782" r="9" fill="${PAPER}"/>
    <text x="108" y="786" fill="#A7B0C2" font-size="13">Paper</text>
    <circle cx="198" cy="782" r="9" fill="${VERMILION}"/>
    <text x="216" y="786" fill="#A7B0C2" font-size="13">Vermilion</text>
    <circle cx="322" cy="782" r="9" fill="${INK}" stroke="#2A3342"/>
    <text x="340" y="786" fill="#A7B0C2" font-size="13">Ink</text>

    <text x="80" y="838" fill="#6F7A8E" font-size="11.5" letter-spacing="3">USAGE</text>
    <text x="80" y="866" fill="#A7B0C2" font-size="13">currentColor inherits text colour.</text>
    <text x="80" y="888" fill="#A7B0C2" font-size="13">1.7px stroke at 24px, round joins.</text>
    <text x="80" y="910" fill="#A7B0C2" font-size="13">Optical size 2–22px inside the box.</text>
  </g>

  ${cells}

  <g font-family="Fira Sans">
    <line x1="80" y1="960" x2="1600" y2="960" stroke="#1A2230"/>
    <text x="80" y="996" fill="#6F7A8E" font-size="12" letter-spacing="2.8">KATANA / ICON SHEET</text>
    <text x="1600" y="996" fill="#6F7A8E" font-size="12" letter-spacing="2.8" text-anchor="end">BRANCH · COMMIT · MERGE · PULL REQUEST · DIFF · HISTORY · TAG · STASH · REMOTE · PUSH · PULL · CONFLICT · REPOSITORY · ISSUE</text>
  </g>
</svg>
`;
}

/* ---------------------------------------------------------------- gallery */

function galleryHtml() {
  const symbols = icons
    .map(
      (icon) =>
        `        <symbol id="k-${icon.name}" viewBox="0 0 24 24">\n          <g stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" fill="none">${icon.body}</g>\n        </symbol>`,
    )
    .join("\n");

  const cards = icons
    .map(
      (icon) => `      <article class="card">
        <div class="stage">
          <svg class="icon" aria-hidden="true"><use href="#k-${icon.name}"></use></svg>
        </div>
        <div class="meta">
          <h3>${icon.label}</h3>
          <a href="icons/${icon.name}.svg">${icon.name}.svg</a>
        </div>
      </article>`,
    )
    .join("\n");

  return `<!doctype html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Katana — Git icon system</title>
  <style>
    :root {
      --bg: #0B0E14;
      --panel: #10141D;
      --tile: #0E121A;
      --line: #1D2533;
      --fg: #F2F4F8;
      --muted: #8B94A7;
      --accent: #E5484D;
      --accent-ink: #FFFFFF;
      --icon-size: 32px;
      color-scheme: dark;
    }
    [data-theme="light"] {
      --bg: #F5F2EB;
      --panel: #FFFFFF;
      --tile: #EFEBE2;
      --line: #E3DDD1;
      --fg: #10141D;
      --muted: #697180;
      --accent: #D93B40;
      color-scheme: light;
    }
    * { box-sizing: border-box; }
    html, body { margin: 0; }
    body {
      background: var(--bg);
      color: var(--fg);
      font-family: "Fira Sans", ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif;
      -webkit-font-smoothing: antialiased;
      transition: background .25s ease, color .25s ease;
    }
    a { color: inherit; text-decoration: none; }
    a:hover { color: var(--accent); }
    button { font: inherit; }
    .wrap { width: min(1160px, calc(100% - 48px)); margin: 0 auto; }
    header { padding: 34px 0 26px; border-bottom: 1px solid var(--line); }
    .bar { display: flex; align-items: center; justify-content: space-between; gap: 24px; }
    .brand { display: flex; align-items: center; gap: 14px; }
    .brand img { width: 34px; height: 34px; display: block; }
    .brand h1 { font-size: 18px; letter-spacing: .22em; margin: 0; font-weight: 600; }
    .brand span { color: var(--muted); font-size: 12px; letter-spacing: .16em; }
    .bar-actions { display: flex; align-items: center; gap: 10px; }
    .pill {
      border: 1px solid var(--line);
      background: transparent;
      color: var(--muted);
      border-radius: 999px;
      padding: 8px 14px;
      font-size: 12px;
      letter-spacing: .08em;
      cursor: pointer;
    }
    .pill:hover { color: var(--fg); border-color: var(--accent); }
    .hero {
      display: grid;
      grid-template-columns: 300px minmax(0, 1fr);
      gap: 58px;
      align-items: center;
      padding: 64px 0 58px;
      border-bottom: 1px solid var(--line);
    }
    .app-art {
      width: 300px;
      aspect-ratio: 1;
      border-radius: 66px;
      box-shadow: 0 28px 80px rgba(0, 0, 0, .42), 0 0 0 1px rgba(255, 255, 255, .06);
      display: block;
    }
    .eyebrow { margin: 0 0 16px; color: var(--accent); font-size: 12px; letter-spacing: .18em; text-transform: uppercase; }
    .hero h2 { margin: 0; max-width: 16ch; font-size: clamp(36px, 5.2vw, 64px); line-height: .98; letter-spacing: -.025em; font-weight: 600; }
    .hero p { max-width: 54ch; margin: 22px 0 0; color: var(--muted); font-size: 17px; line-height: 1.65; }
    .hero .links { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 30px; }
    .button {
      display: inline-flex; align-items: center; gap: 10px;
      border: 1px solid var(--line); border-radius: 999px;
      padding: 11px 17px; font-size: 13px; color: var(--fg);
      background: var(--panel);
    }
    .button.primary { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); }
    .button:hover { border-color: var(--accent); color: var(--fg); }
    .button.primary:hover { color: var(--accent-ink); filter: brightness(1.06); }
    section.icons { padding: 46px 0 28px; }
    .section-head { display: flex; align-items: end; justify-content: space-between; gap: 22px; margin-bottom: 24px; }
    .section-head h2 { margin: 0; font-size: 22px; letter-spacing: -.01em; font-weight: 500; }
    .section-head p { margin: 7px 0 0; color: var(--muted); font-size: 13px; }
    .sizes { display: flex; gap: 4px; padding: 4px; border: 1px solid var(--line); border-radius: 999px; }
    .sizes button {
      border: 0; background: transparent; color: var(--muted);
      padding: 7px 12px; border-radius: 999px; cursor: pointer; font-size: 12px;
    }
    .sizes button:hover { color: var(--fg); }
    .sizes button[aria-pressed="true"] { background: var(--accent); color: var(--accent-ink); }
    .grid {
      display: grid;
      grid-template-columns: repeat(auto-fill, minmax(196px, 1fr));
      gap: 14px;
    }
    .card {
      border: 1px solid var(--line);
      background: var(--panel);
      border-radius: 22px;
      overflow: hidden;
      transition: border-color .2s ease, transform .2s ease;
    }
    .card:hover { border-color: color-mix(in srgb, var(--accent) 55%, var(--line)); transform: translateY(-2px); }
    .stage {
      height: 142px;
      display: grid;
      place-items: center;
      background:
        radial-gradient(120% 120% at 50% 0%, color-mix(in srgb, var(--accent) 8%, transparent), transparent 70%),
        var(--tile);
      border-bottom: 1px solid var(--line);
    }
    .icon { width: var(--icon-size); height: var(--icon-size); color: var(--fg); display: block; }
    .meta { padding: 14px 16px 15px; display: flex; flex-direction: column; gap: 5px; }
    .meta h3 { margin: 0; font-size: 14px; font-weight: 500; }
    .meta a { color: var(--muted); font-size: 11.5px; letter-spacing: .02em; }
    .specs { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 14px; margin: 44px 0 68px; }
    .spec {
      border: 1px solid var(--line);
      border-radius: 22px;
      padding: 22px 22px 24px;
      background: var(--panel);
    }
    .spec .k { color: var(--accent); font-size: 11px; letter-spacing: .16em; text-transform: uppercase; }
    .spec h3 { margin: 12px 0 7px; font-size: 16px; font-weight: 500; }
    .spec p { margin: 0; color: var(--muted); font-size: 13px; line-height: 1.6; }
    .spec code { color: var(--fg); font-size: 12.5px; }
    footer { border-top: 1px solid var(--line); padding: 26px 0 40px; }
    .foot { display: flex; flex-wrap: wrap; justify-content: space-between; gap: 16px; color: var(--muted); font-size: 12px; letter-spacing: .06em; }
    @media (max-width: 800px) {
      .hero { grid-template-columns: 1fr; gap: 34px; padding: 44px 0 40px; }
      .app-art { width: 220px; border-radius: 48px; }
      .section-head { align-items: flex-start; flex-direction: column; }
      .specs { grid-template-columns: 1fr; }
    }
    @media (prefers-reduced-motion: reduce) {
      * { transition: none !important; }
    }
  </style>
</head>
<body>
  <svg width="0" height="0" style="position:absolute" aria-hidden="true">
    <defs>
${symbols}
    </defs>
  </svg>

  <header>
    <div class="wrap bar">
      <div class="brand">
        <img src="katana-mark.svg" alt="">
        <div>
          <h1>KATANA</h1>
          <span>GIT ICON SYSTEM</span>
        </div>
      </div>
      <div class="bar-actions">
        <button class="pill" id="theme" type="button">Light</button>
        <button class="pill" id="reset" type="button">Reset size</button>
      </div>
    </div>
  </header>

  <main class="wrap">
    <section class="hero">
      <img class="app-art" src="katana-app-icon.svg" alt="Katana app icon: a white blade cutting through a vermilion sun">
      <div>
        <p class="eyebrow">14 glyphs · 24px grid</p>
        <h2>A blade through the graph.</h2>
        <p>A Git interface icon set built around one idea: every branch, merge and commit is a cut through the history. Ink-dark surfaces, a vermilion sun, and a washi-white edge. Stroke-based, <code>currentColor</code>, and sized to sit comfortably from 16 to 48 pixels.</p>
        <div class="links">
          <a class="button primary" href="katana-app-icon-1024.png">Download app icon</a>
          <a class="button" href="katana-sprite.svg">SVG sprite</a>
          <a class="button" href="icons.json">Metadata</a>
        </div>
      </div>
    </section>

    <section class="icons">
      <div class="section-head">
        <div>
          <h2>Interface icons</h2>
          <p>Hover a tile to expose the file name. Click a size to test optical weight.</p>
        </div>
        <div class="sizes" role="group" aria-label="Icon size">
          <button type="button" data-size="16">16</button>
          <button type="button" data-size="24">24</button>
          <button type="button" data-size="32" aria-pressed="true">32</button>
          <button type="button" data-size="48">48</button>
          <button type="button" data-size="64">64</button>
        </div>
      </div>
      <div class="grid">
${cards}
      </div>
    </section>

    <section class="specs" aria-label="Specifications">
      <article class="spec">
        <div class="k">Grid</div>
        <h3>24 × 24, 2px safe area</h3>
        <p>Paths stay inside a 20px live area. Round joins and caps keep the graph line soft; filled nodes and circle weights stay constant across the set.</p>
      </article>
      <article class="spec">
        <div class="k">Colour</div>
        <h3>One ink, any theme</h3>
        <p>Every glyph paints with <code>currentColor</code>. Set <code>color</code> on the parent, not the file. The app icon is fixed: vermilion <code>#E5484D</code>, ink <code>#0B0E14</code>, paper <code>#F2F4F8</code>.</p>
      </article>
      <article class="spec">
        <div class="k">Files</div>
        <h3>SVG first, 1024 app icon</h3>
        <p>Standalone files, a symbol sprite, metadata, a 1024px app icon and this gallery. Regenerate everything from the source definitions with <code>node build.mjs</code>.</p>
      </article>
    </section>
  </main>

  <footer>
    <div class="wrap foot">
      <span>KATANA / ICON SYSTEM v1.0</span>
      <span>MIT LICENSED · ORIGINAL WORK</span>
    </div>
  </footer>

  <script>
    const root = document.documentElement;
    const sizeButtons = document.querySelectorAll("[data-size]");
    sizeButtons.forEach((button) => {
      button.addEventListener("click", () => {
        root.style.setProperty("--icon-size", button.dataset.size + "px");
        sizeButtons.forEach((b) => b.setAttribute("aria-pressed", String(b === button)));
      });
    });
    document.getElementById("reset").addEventListener("click", () => {
      root.style.setProperty("--icon-size", "32px");
      sizeButtons.forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.size === "32")));
    });
    const theme = document.getElementById("theme");
    theme.addEventListener("click", () => {
      const light = root.dataset.theme === "light";
      root.dataset.theme = light ? "dark" : "light";
      theme.textContent = light ? "Light" : "Dark";
    });
  </script>
</body>
</html>
`;
}

/* ------------------------------------------------------------------ write */

await mkdir(OUT, { recursive: true });

for (const icon of icons) {
  await writeFile(join(OUT, `${icon.name}.svg`), iconSvg(icon));
}

const sprite = `<svg xmlns="http://www.w3.org/2000/svg" width="0" height="0" style="position:absolute" aria-hidden="true">
  <defs>
${icons
  .map(
    (icon) =>
      `    <symbol id="k-${icon.name}" viewBox="0 0 24 24">\n      <g ${STROKE}>\n        ${icon.body}\n      </g>\n    </symbol>`,
  )
  .join("\n")}
  </defs>
</svg>
`;

await writeFile(join(ROOT, "katana-sprite.svg"), sprite);
await writeFile(join(ROOT, "katana-mark.svg"), markSvg(24));
await writeFile(join(ROOT, "katana-mark-64.svg"), markSvg(64));
await writeFile(join(ROOT, "katana-app-icon.svg"), appIcon({ bg: true }));
await writeFile(join(ROOT, "preview.svg"), previewSvg());
await writeFile(join(ROOT, "gallery.html"), galleryHtml());
await writeFile(
  join(ROOT, "icons.json"),
  JSON.stringify(
    {
      name: "Katana",
      version: "1.0.0",
      format: "svg",
      grid: 24,
      viewBox: "0 0 24 24",
      stroke: 1.7,
      license: "MIT",
      sprite: "katana-sprite.svg",
      mark: "katana-mark.svg",
      appIcon: "katana-app-icon.svg",
      icons: icons.map(({ name, label, keywords }) => ({
        name,
        label,
        file: `icons/${name}.svg`,
        keywords,
      })),
    },
    null,
    2,
  ) + "\n",
);

console.log(`wrote ${icons.length} icons + mark + app icon + preview`);
