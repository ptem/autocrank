use crate::markdown::escape_html;
use crate::merkle::{WorkspaceEvaluation, compute_next_frontier};
use crate::model::*;
use crate::workspace::{ThreadData, Workspace};
use std::collections::BTreeMap;

pub use crate::web::state::{AccessMode, PageChrome};

pub fn badge_class(tone: BadgeTone) -> &'static str {
    match tone {
        BadgeTone::Success => "success",
        BadgeTone::Primary => "primary",
        BadgeTone::Warning => "warning",
        BadgeTone::Error => "error",
        BadgeTone::Muted => "muted",
    }
}

pub fn card_kind_code(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Claim => "CLAIM",
        CardKind::Definition => "DEF",
        CardKind::Example => "EX",
        CardKind::DeadEnd => "DEAD",
    }
}

pub(super) fn render_driver_options(
    drivers: &[(&str, &crate::drivers::DriverConfig)],
    selected: &str,
) -> String {
    let mut out = String::new();
    for (name, cfg) in drivers {
        let sel = if *name == selected { " selected" } else { "" };
        let kind_lbl = match cfg {
            crate::drivers::DriverConfig::Cli { .. } => "CLI",
            crate::drivers::DriverConfig::OpenAiCompat { .. } => "API/local",
            crate::drivers::DriverConfig::Anthropic { .. } => "API",
        };
        out.push_str(&format!(
            r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
            n = escape_html(name),
        ));
    }
    out
}

pub(super) fn render_priority_badge(
    raw: CardPriority,
    effective: CardPriority,
    low_title: &str,
) -> String {
    match effective {
        CardPriority::High => {
            let tip = if raw == CardPriority::High {
                "High frontier priority"
            } else {
                "Inherited high frontier priority (blocks a high-priority card)"
            };
            format!(r#"<span class="rail-prio is-high" title="{tip}">HIGH</span>"#)
        }
        CardPriority::Low => {
            format!(
                r#"<span class="rail-prio is-low" title="{}">LOW</span>"#,
                escape_html(low_title)
            )
        }
        CardPriority::Normal => String::new(),
    }
}

/// Renders the unified Quiet-when-clean + Mono Instrument Code status chip (`●`, `● ✓`, `● STALE`, `● GAP`, ...).
pub fn render_status_chip(tone: &str, code: &str, human_verified: bool) -> String {
    let txt_cls = match tone {
        "err" => "t-err",
        "warn" => "t-warn",
        "live" => "t-live",
        "ok" if human_verified => "t-ok",
        _ => "t-mute",
    };
    let code_html = if code.is_empty() {
        String::new()
    } else {
        format!("<span>{}</span>", escape_html(code))
    };
    format!(
        r#"<span class="st-chip {txt_cls}"><span class="st-dot {tone}"></span>{code_html}</span>"#
    )
}

/// Renders the Option A live running chip (`10px` spinner arc + mono stage code e.g. `REF 2`, `COOK 2/3`).
pub fn render_live_chip(stage_code: &str) -> String {
    format!(
        r#"<span class="st-chip t-live cb-ref-light is-on"><svg class="spin-arc" viewBox="0 0 16 16" fill="none" aria-hidden="true"><circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-opacity="0.22" stroke-width="2"/><path d="M13.5 8A5.5 5.5 0 0 0 8 2.5" stroke="var(--live)" stroke-width="2" stroke-linecap="round"/></svg><span class="live-stage">{code}</span></span>"#,
        code = escape_html(stage_code),
    )
}

fn katex_macros_json(ws: &Workspace, td: &ThreadData) -> String {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (cv, _, _) in ws.effective_conventions(&td.slug).values() {
        if let Some((ref k, ref v)) = cv.katex_macro {
            map.insert(k.clone(), v.clone());
        }
    }
    crate::web::state::json_for_script(&map)
}

pub(super) fn inline_wordmark_svg() -> String {
    let raw = crate::web::assets::WORDMARK_SVG_STR;
    let without_defs = if let (Some(a), Some(b)) = (raw.find("<defs>"), raw.find("</defs>")) {
        format!("{}{}", &raw[..a], &raw[b + "</defs>".len()..])
    } else {
        raw.to_string()
    };
    without_defs.replacen("<svg ", r#"<svg class="brand-logo" "#, 1)
}

fn render_cooking_pan_svg(extra_cls: &str, clip_id: &str) -> String {
    let cls = if extra_cls.is_empty() {
        "swarm-icon cook-pan-svg".to_string()
    } else {
        format!("swarm-icon cook-pan-svg {extra_cls}")
    };
    format!(
        r##"<svg class="{cls}" data-cook-pan="1" viewBox="0 0 100 92" aria-hidden="true"><defs><clipPath id="{clip_id}" clipPathUnits="userSpaceOnUse"><path d="M-80 -120 L180 -120 L180 67 L65 67 A27.5 5.4 0 0 1 10 67 L-80 67 Z"/></clipPath></defs><line class="pan-burner" data-pan-burner="1" x1="23.7" y1="86.4" x2="51.3" y2="86.4" stroke-width="3.0" stroke-linecap="round" opacity="0.52"/><g data-pan-rig="1"><g class="pan-back"><path class="pan-body" fill-rule="evenodd" d="M62.5 67.6 C66 67.2 69 65.8 73 64.2 L92.2 56.8 C95.2 55.6 97.4 57.5 96.7 60.1 C96.1 62.3 93.9 63.1 91.5 63.8 L72.5 69.8 C68.5 71 65.5 72.4 62.0 73.2 Z M93.35 59.8 A1.65 1.65 0 1 0 90.05 59.8 A1.65 1.65 0 1 0 93.35 59.8 Z"/><ellipse class="pan-cavity" cx="37.5" cy="67" rx="27.5" ry="5.4"/><path class="pan-back-rim" d="M10.6 67 A26.9 5.2 0 0 1 64.4 67" fill="none" stroke-width="1.2"/></g><g clip-path="url(#{clip_id})"><g data-pan-local="1"><g data-pan-slot="0" transform="translate(23.4,64.4) scale(0.96) rotate(-7)"><path class="glyph-accent glyph-thin" d="M-5.6 -7.4 L-5.6 7.4 M-2.2 -7.4 L-2.2 7.4 M-5.6 -7.4 L1.4 -7.4 C4.8 -7.4 6.4 -5.5 6.4 -3.1 C6.4 -0.7 4.8 1.2 1.4 1.2 L-2.2 1.2 M-5.6 7.4 L-2.2 7.4" fill="none" stroke-linecap="round" stroke-linejoin="round"/></g><g data-pan-slot="1" transform="translate(37.5,65.2) scale(0.96) rotate(4)"><path class="glyph-ink" d="M-3.4 -6.4 C-1.0 -8.0 4.6 -7.6 5.2 -1.8 C5.6 3.4 3.2 7.4 -0.8 7.4 C-4.2 7.4 -5.8 5.0 -5.4 2.0 C-5.0 -0.8 -2.0 -2.2 1.0 -1.8 C3.4 -1.4 4.8 0.2 5.0 1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/></g><g data-pan-slot="2" transform="translate(51.6,64.4) scale(0.96) rotate(7)"><path class="glyph-accent" d="M-6.6 -4.6 C-5.2 -7.4 -2.8 -7.2 -1.4 -3.6 L1.4 3.6 C2.8 7.2 5.2 7.4 6.6 4.6 M5.2 -7.0 L-5.2 7.0" fill="none" stroke-linecap="round" stroke-linejoin="round"/></g></g><g data-pan-world="1"></g></g><g class="pan-front"><path class="pan-body" d="M10 67 C11.4 76.4 16.1 81.8 22.2 81.8 L52.8 81.8 C58.9 81.8 63.6 76.4 65 67 A27.5 5.4 0 0 1 10 67 Z"/><path class="pan-front-lip" d="M10.6 67 A26.9 5.2 0 0 0 64.4 67" fill="none" stroke-width="1.35" stroke-linecap="round"/></g></g></svg>"##,
    )
}

const COOK_PAN_SCRIPT: &str = r##"
    (function () {
      var SPEED = 1.25;
      var G = 460;
      var cfg = { cx: 37.5, cy: 67.0, restYOffset: 2.2, rx: 15.2, rz: 1.5, pivotX: 89.5, pivotY: 60, glyphScale: 0.96 };
      var LANES = [-14.2, 0.0, 14.2];
      var PEAK_BANDS = [28, 37, 45];
      var DECK = [
        '<path class="glyph-accent glyph-thin" d="M-5.6 -7.4 L-5.6 7.4 M-2.2 -7.4 L-2.2 7.4 M-5.6 -7.4 L1.4 -7.4 C4.8 -7.4 6.4 -5.5 6.4 -3.1 C6.4 -0.7 4.8 1.2 1.4 1.2 L-2.2 1.2 M-5.6 7.4 L-2.2 7.4" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
        '<path class="glyph-ink" d="M-3.4 -6.4 C-1.0 -8.0 4.6 -7.6 5.2 -1.8 C5.6 3.4 3.2 7.4 -0.8 7.4 C-4.2 7.4 -5.8 5.0 -5.4 2.0 C-5.0 -0.8 -2.0 -2.2 1.0 -1.8 C3.4 -1.4 4.8 0.2 5.0 1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
        '<path class="glyph-accent" d="M-6.6 -4.6 C-5.2 -7.4 -2.8 -7.2 -1.4 -3.6 L1.4 3.6 C2.8 7.2 5.2 7.4 6.6 4.6 M5.2 -7.0 L-5.2 7.0" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
        '<path class="glyph-ink" d="M0 -7.2 L7.0 6.6 L-7.0 6.6 Z" fill="none" stroke-linejoin="round"/>',
        '<path class="glyph-accent" d="M-0.4 -7.4 C3.8 -8.0 6.8 -4.4 6.2 0.8 C5.6 5.6 2.0 7.8 -1.8 7.4 C-5.4 7.0 -7.0 3.6 -6.2 -1.0 C-5.4 -5.4 -2.2 -7.6 1.2 -7.4 C3.2 -7.2 3.8 -5.4 1.8 -3.6" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
        '<circle class="glyph-ink glyph-thin" r="6.5" fill="none"/><path class="glyph-ink glyph-thin" d="M-4.3 -4.3 L4.3 4.3 M4.3 -4.3 L-4.3 4.3" fill="none" stroke-linecap="round"/>',
        '<path class="glyph-accent" d="M-5.4 -7.0 L5.4 7.0 M4.8 -7.2 L4.8 -3.4 C4.8 -1.6 3.0 -0.8 1.2 -0.6 M-1.2 0.8 C-3.4 1.6 -4.8 3.2 -4.8 5.2 L-4.8 7.2 L-1.8 7.2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
        '<path class="glyph-ink" d="M-6.6 7.0 L-3.0 7.0 L-3.0 5.0 C-5.4 3.3 -6.4 0.7 -6.0 -2.2 C-5.4 -5.6 -2.8 -7.4 0 -7.4 C2.8 -7.4 5.4 -5.6 6.0 -2.2 C6.4 0.7 5.4 3.3 3.0 5.0 L3.0 7.0 L6.6 7.0" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
        '<path class="glyph-accent" d="M-5.8 -4.6 C-4.2 -7.4 1.4 -7.4 6.6 -6.8 M1.2 -6.8 L-2.0 5.2 C-2.8 7.4 -5.0 7.8 -6.4 6.4 M-1.2 0.2 L4.2 -0.2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
        '<circle class="glyph-ink glyph-thin" r="6.5" fill="none"/><path class="glyph-ink glyph-thin" d="M0 -6.3 L0 6.3 M-6.3 0 L6.3 0" fill="none" stroke-linecap="round"/>',
        '<path class="glyph-accent" d="M6.2 -4.8 L6.2 -7.4 L-6.2 -7.4 L0.8 0 L-6.2 7.4 L6.2 7.4 L6.2 4.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
        '<path class="glyph-ink" d="M-4.4 -4.6 C-7.2 -4.6 -7.2 0.2 -4.4 0.2 L6.6 0.2 M3.0 -3.4 L6.8 0.2 L3.0 3.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
        '<path class="glyph-accent" d="M0 0 C2.5 -5.0 7.8 -5.0 7.8 0 C7.8 5.0 2.5 5.0 0 0 C-2.5 -5.0 -7.8 -5.0 -7.8 0 C-7.8 5.0 -2.5 5.0 0 0 Z" fill="none" stroke-linejoin="round"/>',
        '<path class="glyph-ink" d="M-6.8 6.6 L6.8 6.6 M-3.6 6.6 L-3.6 -6.2 M3.6 6.6 L3.6 -6.2 M-5.4 -6.2 L-3.6 -6.2 M3.6 -6.2 L5.4 -6.2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>'
      ];

      function rand(a, b) { return a + Math.random() * (b - a); }
      function normalizeAngle(deg) { return (((deg % 360) + 540) % 360) - 180; }
      function shuffled(arr) {
        var out = arr.slice();
        for (var i = out.length - 1; i > 0; i--) {
          var j = Math.floor(Math.random() * (i + 1));
          var t = out[i]; out[i] = out[j]; out[j] = t;
        }
        return out;
      }

      var activeDeck = [0, 1, 2], nextCursor = 3, nextSlot = 0, tossCount = 0, pendingSwap = -1;
      var items = [0, 1, 2].map(function (idx) {
        var r = [-7, 4, 7][idx];
        return { idx: idx, x: LANES[idx], y: 0, z: idx % 2 === 0 ? -0.7 : 0.7, vx: 0, vy: 0, vz: 0, rot: r, targetRot: r, spin: 0, flying: false, squash: 0, duck: 0 };
      });
      var panY = 0, panV = 0, clock = 0.9, stage = 0, heatPulse = 0;
      var rafId = null, lastTs = 0;

      function params() { return { dy: panY * 0.42, angle: panY * 1.45 }; }
      function localToWorld(lx, ly, p) {
        var rad = p.angle * Math.PI / 180, c = Math.cos(rad), s = Math.sin(rad);
        var dx = lx - cfg.pivotX, dy0 = ly - cfg.pivotY;
        return { x: cfg.pivotX + dx * c - dy0 * s, y: cfg.pivotY + dx * s + dy0 * c - p.dy };
      }

      function getMountedPans() {
        var nodes = document.querySelectorAll('svg[data-cook-pan="1"]');
        var out = [];
        for (var i = 0; i < nodes.length; i++) {
          var svg = nodes[i];
          var rig = svg.querySelector('[data-pan-rig="1"]');
          var loc = svg.querySelector('[data-pan-local="1"]');
          var wrd = svg.querySelector('[data-pan-world="1"]');
          var brn = svg.querySelector('[data-pan-burner="1"]');
          if (!rig || !loc || !wrd || !brn) continue;
          var s0 = svg.querySelector('[data-pan-slot="0"]');
          var s1 = svg.querySelector('[data-pan-slot="1"]');
          var s2 = svg.querySelector('[data-pan-slot="2"]');
          if (!s0 || !s1 || !s2) continue;
          var host = svg.closest(".swarm-strip");
          var churning = !!(host && !host.hidden && host.classList.contains("is-churning") && !svg.closest("[hidden]"));
          out.push({ svg: svg, rig: rig, loc: loc, wrd: wrd, brn: brn, slots: [s0, s1, s2], churning: churning });
        }
        return out;
      }

      function syncGlyphMarkup(pans) {
        for (var i = 0; i < pans.length; i++) {
          for (var s = 0; s < 3; s++) {
            var slotEl = pans[i].slots[s];
            var want = String(activeDeck[s]);
            if (slotEl.getAttribute("data-deck-idx") !== want) {
              slotEl.innerHTML = DECK[activeDeck[s]];
              slotEl.setAttribute("data-deck-idx", want);
            }
          }
        }
      }

      function resetToRest() {
        panY = 0; panV = 0; clock = 0.9; stage = 0; heatPulse = 0; pendingSwap = -1;
        var rots = [-7, 4, 7];
        for (var i = 0; i < 3; i++) {
          var f = items[i];
          f.x = LANES[i]; f.y = 0; f.z = i % 2 === 0 ? -0.7 : 0.7;
          f.vx = f.vy = f.vz = f.spin = 0;
          f.rot = rots[i]; f.targetRot = rots[i];
          f.flying = false; f.squash = 0; f.duck = 0;
        }
      }

      function beginWindup() {
        panV -= 52; stage = 1; heatPulse = 1;
        if ((tossCount + 1) % 2 === 0) { pendingSwap = nextSlot; nextSlot = (nextSlot + 1) % 3; }
        else { pendingSwap = -1; }
      }

      function toss() {
        tossCount++;
        if (pendingSwap >= 0) {
          var cand = nextCursor % DECK.length, guard = 0;
          while (activeDeck.indexOf(cand) !== -1 && guard++ < DECK.length) cand = (cand + 1) % DECK.length;
          nextCursor = (cand + 1) % DECK.length;
          activeDeck[pendingSwap] = cand;
          items[pendingSwap].duck = 0;
          pendingSwap = -1;
        }
        var p = params(), targetLanes = shuffled(LANES), targetPeaks = shuffled(PEAK_BANDS);
        for (var i = 0; i < items.length; i++) {
          var f = items[i];
          if (f.flying) continue;
          var restBaseY = cfg.cy + f.z * 0.55 - cfg.restYOffset;
          var wp = localToWorld(cfg.cx + f.x, restBaseY, p);
          var startX = wp.x - cfg.cx, startY = Math.max(0, restBaseY - wp.y);
          var peak = targetPeaks[i] + rand(-1.5, 1.5);
          var landX = targetLanes[i] + rand(-0.9, 0.9), landZ = rand(-cfg.rz, cfg.rz);
          f.x = startX; f.y = startY;
          f.vy = Math.sqrt(2 * G * Math.max(12, peak - startY * 0.45));
          var air = (f.vy + Math.sqrt(f.vy * f.vy + 2 * G * startY)) / G;
          f.vx = (landX - f.x) / air; f.vz = (landZ - f.z) / air;
          f.rot = normalizeAngle(f.rot + p.angle);
          f.targetRot = rand(-9, 9);
          var turns = (Math.random() < 0.78 ? 1 : 2) * (f.x < 1 ? 1 : -1);
          f.spin = (turns * 360 + f.targetRot - f.rot) / air;
          f.flying = true;
        }
      }

      function step(dt) {
        clock += dt;
        heatPulse = Math.max(0, heatPulse - dt * 1.5);
        if (stage === 0 && clock > 1.55) beginWindup();
        if (stage === 1 && clock > 1.67) { panV += 158; stage = 2; }
        if (stage === 2 && clock > 1.72) { toss(); stage = 0; clock = 0; }
        panV += (-320 * panY - 20 * panV) * dt;
        panY += panV * dt;

        for (var idx = 0; idx < items.length; idx++) {
          var f = items[idx];
          f.squash *= Math.max(0, 1 - 10 * dt);
          if (idx === pendingSwap && (stage === 1 || stage === 2)) f.duck = Math.min(1, f.duck + dt * 9.5);
          else f.duck = Math.max(0, f.duck - dt * 10);

          if (!f.flying) {
            f.rot += (f.targetRot - f.rot) * Math.min(1, dt * 8);
            if (Math.random() < 0.5 * dt && stage === 0) {
              var p = params(), restBaseY = cfg.cy + f.z * 0.55 - cfg.restYOffset;
              var wp = localToWorld(cfg.cx + f.x, restBaseY, p);
              f.x = wp.x - cfg.cx; f.y = Math.max(0, restBaseY - wp.y);
              f.rot = normalizeAngle(f.rot + p.angle);
              f.vy = rand(34, 50);
              var hopAir = (f.vy + Math.sqrt(f.vy * f.vy + 2 * G * f.y)) / G;
              f.targetRot = rand(-9, 9);
              f.spin = (f.targetRot - f.rot) / hopAir;
              f.flying = true;
            }
            continue;
          }
          f.vy -= G * dt; f.x += f.vx * dt; f.y += f.vy * dt; f.z += f.vz * dt; f.rot += f.spin * dt;
          if (f.y > 0) continue;
          f.y = 0; f.squash = Math.min(1, -f.vy / 165);
          if (f.vy < -95) {
            f.vy *= -0.25; f.vx *= 0.35; f.vz *= 0.35;
            f.rot = normalizeAngle(f.rot); f.spin = (f.targetRot - f.rot) * 4;
          } else {
            f.vx = f.vy = f.vz = f.spin = 0; f.rot = normalizeAngle(f.rot); f.flying = false;
            f.x = Math.max(-cfg.rx, Math.min(cfg.rx, f.x));
            f.z = Math.max(-cfg.rz, Math.min(cfg.rz, f.z));
          }
        }
      }

      function drawPans(pans) {
        syncGlyphMarkup(pans);
        var p = params();
        var panTf = "translate(0," + (-p.dy).toFixed(2) + ") rotate(" + p.angle.toFixed(2) + " " + cfg.pivotX + " " + cfg.pivotY + ")";
        var invTf = "rotate(" + (-p.angle).toFixed(2) + " " + cfg.pivotX + " " + cfg.pivotY + ") translate(0," + p.dy.toFixed(2) + ")";
        var brnOp = (0.45 + heatPulse * 0.53).toFixed(2);
        var sorted = items.slice().sort(function (a, b) { return (a.z + a.y * 0.08) - (b.z + b.y * 0.08); });

        for (var k = 0; k < pans.length; k++) {
          var pan = pans[k];
          pan.rig.setAttribute("transform", panTf);
          pan.wrd.setAttribute("transform", invTf);
          pan.brn.setAttribute("opacity", pan.churning ? brnOp : "0.55");
          for (var j = 0; j < sorted.length; j++) {
            var f = sorted[j];
            var g = pan.slots[f.idx];
            var target = f.flying ? pan.wrd : pan.loc;
            if (g.parentNode !== target) target.appendChild(g);
            else target.appendChild(g);
            var lift = f.flying ? f.y : 0;
            var near = 1 / (1 - (f.z * 0.014 + Math.max(0, lift) * 0.002));
            var sx = cfg.cx + f.x * near;
            var sy = cfg.cy + f.z * 0.55 - cfg.restYOffset - lift + f.duck * 4.8;
            var ds = (1 - f.duck * 0.2) * cfg.glyphScale;
            g.setAttribute("transform",
              "translate(" + sx.toFixed(2) + "," + sy.toFixed(2) + ") " +
              "scale(" + ((1 + 0.22 * f.squash) * near * ds).toFixed(3) + "," + ((1 - 0.25 * f.squash) * near * ds).toFixed(3) + ") " +
              "rotate(" + f.rot.toFixed(1) + ")"
            );
            g.setAttribute("opacity", (1 - f.duck * 0.85).toFixed(2));
          }
        }
      }

      function tick(now) {
        var pans = getMountedPans();
        var anyChurning = false;
        for (var i = 0; i < pans.length; i++) {
          if (pans[i].churning) { anyChurning = true; break; }
        }
        if (!anyChurning || (window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches)) {
          rafId = null;
          resetToRest();
          drawPans(pans);
          return;
        }
        if (!document.hidden) {
          var dt = Math.min((now - lastTs) / 1000, 1 / 30) * SPEED;
          step(dt / 2); step(dt / 2);
          drawPans(pans);
        }
        lastTs = now;
        rafId = requestAnimationFrame(tick);
      }

      window.autocrankSyncCookingPans = function () {
        var pans = getMountedPans();
        var anyChurning = false;
        for (var i = 0; i < pans.length; i++) {
          if (pans[i].churning) { anyChurning = true; break; }
        }
        if (!anyChurning || (window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches)) {
          if (rafId !== null) { cancelAnimationFrame(rafId); rafId = null; }
          resetToRest();
          drawPans(pans);
          return;
        }
        drawPans(pans);
        if (rafId === null) {
          lastTs = performance.now();
          rafId = requestAnimationFrame(tick);
        }
      };
    })();
"##;

const SOFT_NAV_SCRIPT: &str = r##"
    (function () {
      var navSeq = 0;
      var navCtrl = null;
      var pdfSwapSeq = 0;

      function isStaticOrFile() {
        return !document.body
          || document.body.hasAttribute("data-static-export")
          || location.protocol === "file:"
          || typeof fetch !== "function"
          || !window.history
          || typeof window.history.pushState !== "function";
      }

      function matchWorkbenchCard(url) {
        var wbCenter = document.getElementById("wb-center");
        var wbRight = document.getElementById("wb-right");
        var shell = document.querySelector(".shell-3col[data-wb-thread]");
        if (!wbCenter || !wbRight || !shell) return false;
        if (url.searchParams.has("job")) return false;
        var curThread = shell.getAttribute("data-wb-thread") || "";
        var m = url.pathname.match(/^\/t\/([^/]+)\/c\/([^/]+)$/);
        if (!m) return false;
        try {
          return decodeURIComponent(m[1]) === curThread;
        } catch (_) {
          return m[1] === curThread;
        }
      }

      function matchLibraryRoute(url) {
        if (!document.getElementById("lib-pane")) return false;
        var p = url.pathname;
        if (p === "/library") return true;
        if (p.indexOf("/library/pdf/") === 0) {
          return false;
        }
        return /^\/library\/[^/]+(?:\/e\/[^/]+)?$/.test(p);
      }

      function syncLibraryPdf(data) {
        var bar = document.getElementById("lib-pdf-bar");
        var barTitle = document.getElementById("lib-pdf-title");
        var openLink = document.getElementById("lib-pdf-open");
        var stage = document.getElementById("lib-pdf-stage");
        var emptyBox = document.getElementById("lib-pdf-empty");
        if (!stage) return;

        var nextUrl = data.pdf_iframe_url || "";
        if (!nextUrl) {
          if (bar) bar.hidden = true;
          stage.hidden = true;
          if (data.mode !== "other") {
            stage.innerHTML = "";
            stage.setAttribute("data-pdf-source", "");
            stage.setAttribute("data-pdf-page", "");
            stage.setAttribute("data-pdf-url", "");
          }
          if (emptyBox) {
            emptyBox.innerHTML = data.pdf_empty_html || "";
            emptyBox.hidden = false;
          }
          return;
        }

        if (emptyBox) emptyBox.hidden = true;
        stage.hidden = false;
        if (bar) bar.hidden = data.mode !== "excerpt";
        if (barTitle) barTitle.textContent = data.pdf_bar_title || "Original PDF";
        if (openLink) {
          openLink.href = data.pdf_tab_url || "#";
          openLink.hidden = !data.pdf_tab_url;
        }

        var curSource = stage.getAttribute("data-pdf-source") || "";
        var curUrl = stage.getAttribute("data-pdf-url") || "";
        var nextSource = data.pdf_source || "";
        var nextPage = data.pdf_page != null ? String(data.pdf_page) : "";
        var curFrame = stage.querySelector("iframe.pdf-frame.is-active");

        if (curFrame && (curUrl === nextUrl || (curSource === nextSource && nextPage === ""))) {
          return;
        }

        stage.querySelectorAll("iframe.pdf-frame.is-incoming").forEach(function (f) {
          f.remove();
        });
        stage.setAttribute("data-pdf-source", nextSource);
        stage.setAttribute("data-pdf-page", nextPage);
        stage.setAttribute("data-pdf-url", nextUrl);

        var nextFrame = document.createElement("iframe");
        nextFrame.className = curFrame ? "pdf-frame is-incoming" : "pdf-frame is-active";
        nextFrame.title = "Source PDF";
        nextFrame.src = nextUrl;

        if (!curFrame) {
          stage.innerHTML = "";
          stage.appendChild(nextFrame);
          return;
        }

        var token = ++pdfSwapSeq;
        var done = false;
        function promote() {
          if (done) return;
          done = true;
          if (token !== pdfSwapSeq) {
            nextFrame.remove();
            return;
          }
          nextFrame.classList.remove("is-incoming");
          nextFrame.classList.add("is-active");
          setTimeout(function () {
            if (token !== pdfSwapSeq) return;
            stage.querySelectorAll("iframe.pdf-frame").forEach(function (f) {
              if (f !== nextFrame) f.remove();
            });
          }, 120);
        }
        nextFrame.addEventListener("load", function () {
          setTimeout(promote, 70);
        });
        setTimeout(promote, 2500);
        stage.appendChild(nextFrame);
      }

      function applyWorkbenchPartial(data, targetUrl, opts) {
        var wbCenter = document.getElementById("wb-center");
        var wbRight = document.getElementById("wb-right");
        if (!wbCenter || !wbRight) {
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
          location.assign(targetUrl);
          return;
        }
        var preserveScroll = !!(opts && opts.preserveScroll);
        var prevWs = document.getElementById("split-ws");
        var prevViewMode = prevWs ? prevWs.getAttribute("data-view-mode") : null;
        var prevP = preserveScroll ? document.querySelector(".ws-preview-col") : null;
        var prevR = preserveScroll ? (document.querySelector(".rr-body") || document.querySelector(".right-rail")) : null;
        var prevPreviewTop = prevP ? prevP.scrollTop : 0;
        var prevRightTop = prevR ? prevR.scrollTop : 0;

        wbCenter.innerHTML = data.center_html || "";
        wbRight.innerHTML = data.right_html || "";
        window.AUTOCRANK_DIRTY = false;
        window.__autocrankPendingReload = false;
        var wbSyncBanner = document.getElementById("sync-banner");
        if (wbSyncBanner) wbSyncBanner.classList.remove("visible");
        if (data.title) document.title = data.title;

        if (window.htmx && typeof window.htmx.process === "function") {
          window.htmx.process(wbCenter);
          window.htmx.process(wbRight);
        }
        renderAutocrankMath(wbCenter);
        renderAutocrankMath(wbRight);

        if (
          window.AUTOCRANK_MANUAL_MODE
          && prevViewMode
          && prevViewMode !== "diff"
          && document.querySelector('[data-mode-btn="' + prevViewMode + '"]')
        ) {
          setViewMode(prevViewMode, true);
        } else {
          window.AUTOCRANK_MANUAL_MODE = false;
          applyResponsiveViewMode(true);
        }
        initRightRailTabs();

        var key = (data.thread || "") + "/" + (data.card_id || "");
        var rail = document.querySelector(".shell-3col > .left-rail");
        if (rail) {
          rail.querySelectorAll("a.scard.active, a.rail-item.active").forEach(function (el) {
            el.classList.remove("active");
          });
          var activeCard = null;
          rail.querySelectorAll("a.scard[data-card-key]").forEach(function (el) {
            if (el.getAttribute("data-card-key") === key) activeCard = el;
          });
          if (activeCard) {
            activeCard.classList.add("active");
            var deadDetails = activeCard.closest ? activeCard.closest("details.wb-dead-details") : null;
            if (deadDetails) deadDetails.open = true;
            if (!preserveScroll) {
              try { activeCard.scrollIntoView({ block: "nearest" }); } catch (_) {}
            }
          }
        }

        var nextP = document.querySelector(".ws-preview-col");
        var nextR = document.querySelector(".rr-body") || document.querySelector(".right-rail");
        if (nextP) nextP.scrollTop = preserveScroll ? prevPreviewTop : 0;
        if (nextR) nextR.scrollTop = preserveScroll ? prevRightTop : 0;

        if (opts && opts.push) {
          history.pushState({ autocrankSoft: "wb" }, "", targetUrl);
        }
        lastPathSearch = location.pathname + location.search;
        lastHref = location.href;
        if (typeof window.autocrankEnsureLiveSync === "function") {
          window.autocrankEnsureLiveSync();
        }
        if (opts && opts.hash) {
          var anchor = document.getElementById(opts.hash.slice(1));
          if (anchor) {
            try { anchor.scrollIntoView({ block: "start" }); } catch (_) {}
          }
        }
      }

      function applyLibraryPartial(data, targetUrl, opts) {
        var pane = document.getElementById("lib-pane");
        var headSlot = document.getElementById("lib-head-slot");
        var leftSlot = document.getElementById("lib-left-slot");
        if (!pane || !headSlot || !leftSlot) {
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
          location.assign(targetUrl);
          return;
        }
        var preserveScroll = !!(opts && opts.preserveScroll);
        var prevExPrev = preserveScroll ? document.getElementById("ex-preview") : null;
        var prevExScroll = prevExPrev ? prevExPrev.scrollTop : 0;
        var prevLeftScroll = preserveScroll ? leftSlot.scrollTop : 0;
        var emptyBox = document.getElementById("lib-pdf-empty");
        var prevEmptyScroll = (preserveScroll && emptyBox) ? emptyBox.scrollTop : 0;

        pane.setAttribute("data-lib-mode", data.mode || "other");
        headSlot.innerHTML = data.head_html || "";
        leftSlot.innerHTML = data.left_html || "";
        window.AUTOCRANK_DIRTY = false;
        var libSyncBanner = document.getElementById("sync-banner");
        if (libSyncBanner) libSyncBanner.classList.remove("visible");
        if (data.title) document.title = data.title;
        if (typeof data.tree_html === "string" && typeof window.autocrankRefreshLibTree === "function") {
          window.autocrankRefreshLibTree(
            data.tree_html,
            data.source_count,
            data.excerpt_count,
            data.active_source || null,
            data.active_excerpt || null,
            { preserveScroll: preserveScroll }
          );
        } else if (typeof window.autocrankSetLibActive === "function") {
          window.autocrankSetLibActive(data.active_source || null, data.active_excerpt || null, { preserveScroll: preserveScroll });
        }
        if (typeof window.autocrankSyncLibraryThread === "function") {
          window.autocrankSyncLibraryThread();
        }
        if (window.htmx && typeof window.htmx.process === "function") {
          window.htmx.process(headSlot);
          window.htmx.process(leftSlot);
        }
        renderAutocrankMath(headSlot);
        renderAutocrankMath(leftSlot);
        syncLibraryPdf(data);
        if (emptyBox && !emptyBox.hidden) {
          renderAutocrankMath(emptyBox);
          emptyBox.scrollTop = preserveScroll ? prevEmptyScroll : 0;
        }

        var nextExPrev = document.getElementById("ex-preview");
        if (nextExPrev) nextExPrev.scrollTop = preserveScroll ? prevExScroll : 0;
        leftSlot.scrollTop = preserveScroll ? prevLeftScroll : 0;

        if (opts && opts.push) {
          history.pushState({ autocrankSoft: "lib" }, "", targetUrl);
        }
        lastPathSearch = location.pathname + location.search;
        lastHref = location.href;
        if (typeof window.autocrankEnsureLiveSync === "function") {
          window.autocrankEnsureLiveSync();
        }
      }

      var lastPathSearch = location.pathname + location.search;
      var lastHref = location.href;
      window.addEventListener("hashchange", function () {
        lastHref = location.href;
      });

      function softNavigate(kind, urlObj, opts) {
        if (kind === "lib" && !urlObj.searchParams.has("t")) {
          var libT = "";
          try { libT = new URLSearchParams(location.search).get("t") || ""; } catch (_) {}
          if (!libT) {
            try { libT = sessionStorage.getItem("autocrank_last_thread") || ""; } catch (_) {}
          }
          if (!libT) {
            var tSel = document.querySelector('header.topbar select[aria-label="Select thread"]');
            if (tSel && tSel.value) libT = tSel.value;
          }
          if (libT) urlObj.searchParams.set("t", libT);
        }
        var targetUrl = urlObj.pathname + urlObj.search + (urlObj.hash || "");
        var seq = ++navSeq;
        if (navCtrl) {
          try { navCtrl.abort(); } catch (_) {}
        }
        navCtrl = typeof AbortController === "function" ? new AbortController() : null;
        if (window.__autocrankJobES) {
          try { window.__autocrankJobES.close(); } catch (_) {}
          window.__autocrankJobES = null;
        }
        if (window.__autocrankJobRedirectTimer) {
          clearTimeout(window.__autocrankJobRedirectTimer);
          window.__autocrankJobRedirectTimer = null;
        }

        var didStartBusy = false;
        if (typeof window.autocrankBusyStart === "function") {
          window.autocrankBusyStart();
          didStartBusy = true;
        }
        function endBusy() {
          if (didStartBusy) {
            didStartBusy = false;
            if (typeof window.autocrankBusyEnd === "function") window.autocrankBusyEnd();
          }
        }

        fetch(urlObj.pathname + urlObj.search, {
          headers: { "X-Autocrank-Partial": "1", "Accept": "application/json" },
          cache: "no-store",
          signal: navCtrl ? navCtrl.signal : undefined
        })
          .then(function (resp) {
            var ct = resp.headers.get("content-type") || "";
            if (!resp.ok || ct.indexOf("application/json") === -1) {
              throw new Error("non-partial response");
            }
            return resp.json();
          })
          .then(function (data) {
            endBusy();
            if (seq !== navSeq) return;
            if (opts && opts.preserveScroll) {
              var act = document.activeElement;
              var libEditing = typeof window.__autocrankIsLibTreeEditing === "function" && window.__autocrankIsLibTreeEditing();
              var activeEditing = !!(
                act && (act.tagName === "INPUT" || act.tagName === "TEXTAREA" || act.tagName === "SELECT" || act.isContentEditable)
              );
              if (window.AUTOCRANK_DIRTY || document.querySelector("dialog[open]") || activeEditing || libEditing) {
                window.__autocrankPendingReload = true;
                return;
              }
            }
            var merged = {
              push: !!(opts && opts.push),
              preserveScroll: !!(opts && opts.preserveScroll),
              hash: urlObj.hash || ""
            };
            if (kind === "wb") applyWorkbenchPartial(data, targetUrl, merged);
            else applyLibraryPartial(data, targetUrl, merged);
          })
          .catch(function (err) {
            endBusy();
            if (err && err.name === "AbortError") return;
            if (seq !== navSeq) return;
            if (!(opts && opts.preserveScroll)) {
              if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
              location.assign(urlObj.href);
            }
          });
      }

      window.autocrankSoftRefreshLibrary = function () {
        if (isStaticOrFile() || !document.getElementById("lib-pane")) return false;
        try {
          var u = new URL(location.href);
          if (!matchLibraryRoute(u)) return false;
          u.searchParams.delete("msg");
          u.searchParams.delete("err");
          softNavigate("lib", u, { push: false, preserveScroll: true });
          return true;
        } catch (_) {
          return false;
        }
      };

      document.addEventListener("click", function (ev) {
        if (ev.defaultPrevented || ev.button !== 0 || ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) {
          return;
        }
        var a = ev.target && ev.target.closest ? ev.target.closest("a[href]") : null;
        if (!a) return;
        if ((a.target && a.target !== "_self") || a.hasAttribute("download")) {
          return;
        }
        var url;
        try { url = new URL(a.href, location.href); } catch (_) { return; }
        if (url.origin !== location.origin) return;

        var samePathSearch = url.pathname + url.search === location.pathname + location.search;
        if (!samePathSearch && window.AUTOCRANK_DIRTY) {
          if (!window.confirm("You have unsaved edits. Discard them and switch views?")) {
            ev.preventDefault();
            return;
          }
          window.AUTOCRANK_DIRTY = false;
        }

        var allowSoft = !isStaticOrFile() && !a.hasAttribute("data-no-soft-nav");
        var kind = null;
        if (allowSoft) {
          if (matchWorkbenchCard(url)) kind = "wb";
          else if (matchLibraryRoute(url)) kind = "lib";
        }
        if (!kind) {
          if (!samePathSearch && typeof window.autocrankBusyNav === "function") {
            window.autocrankBusyNav();
          }
          return;
        }

        ev.preventDefault();
        if (samePathSearch) {
          if (url.hash) {
            var el = document.getElementById(url.hash.slice(1));
            if (el) { try { el.scrollIntoView({ block: "start" }); } catch (_) {} }
          }
          return;
        }
        softNavigate(kind, url, { push: true, preserveScroll: false });
      });

      window.addEventListener("popstate", function () {
        if (isStaticOrFile()) return;
        var url;
        try { url = new URL(location.href); } catch (_) { return; }
        var nextPathSearch = url.pathname + url.search;
        if (nextPathSearch === lastPathSearch) {
          lastHref = location.href;
          return;
        }
        if (window.AUTOCRANK_DIRTY) {
          if (!window.confirm("You have unsaved edits. Discard them and switch views?")) {
            try { history.pushState(null, "", lastHref); } catch (_) {}
            return;
          }
          window.AUTOCRANK_DIRTY = false;
        }
        lastPathSearch = nextPathSearch;
        lastHref = location.href;
        if (matchWorkbenchCard(url)) {
          softNavigate("wb", url, { push: false, preserveScroll: false });
        } else if (matchLibraryRoute(url)) {
          softNavigate("lib", url, { push: false, preserveScroll: false });
        } else {
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
          location.reload();
        }
      });
    })();
"##;

#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; shrinks once inline JS moves to assets/js in P2-21"
)]
pub fn page_shell(
    ws: &Workspace,
    active_thread: &ThreadData,
    active_tab: &str,
    title: &str,
    chrome: PageChrome<'_>,
    body_inner: &str,
) -> String {
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let thread_opts: String = ws
        .threads
        .iter()
        .map(|(slug, td)| {
            let sel = if slug == &active_thread.slug {
                " selected"
            } else {
                ""
            };
            format!(
                r#"<option value="{s}" data-mode="{m}"{sel}>{s} ({m})</option>"#,
                s = escape_html(slug),
                m = td.config.mode
            )
        })
        .collect();

    let slug_esc = escape_html(&active_thread.slug);
    let new_thread_pop = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details class="pop-wrap">
  <summary class="btn" title="Create new thread">+</summary>
  <div class="pop-menu">
    <form method="post" action="/threads/new" class="form-stack" data-no-dirty="1">
      <input type="hidden" name="csrf" value="{csrf}" />
      <label>Thread title
        <input type="text" name="title" placeholder="e.g. Sphere packing bounds" required />
      </label>
      <label>Verification mode
        <select name="mode">
          <option value="hybrid">hybrid (Python/Sage + optional Lean 4)</option>
          <option value="informal">informal (computational + referee)</option>
          <option value="formal">formal (Lean 4 required)</option>
        </select>
      </label>
      <label>Research question (optional)
        <input type="text" name="question" placeholder="Main question for this thread" />
      </label>
      <button type="submit" class="primary">Create thread</button>
    </form>
  </div>
</details>"#,
            csrf = escape_html(csrf_token)
        )
    };
    let sync_nav = if mode.is_read_only() {
        String::new()
    } else {
        let sync_dot = match chrome.sync_indicator {
            crate::sync::SyncNavIndicator::Conflict => {
                r#"<span class="sync-nav-dot err" title="Sync paused with conflict" aria-label="Sync conflict"></span>"#
                    .to_string()
            }
            crate::sync::SyncNavIndicator::Behind(n) => format!(
                r#"<span class="sync-nav-dot warn" title="{n} incoming commit(s) from origin" aria-label="{n} incoming commits"></span>"#
            ),
            crate::sync::SyncNavIndicator::Clean => String::new(),
        };
        format!(
            r#"<a href="/sync?t={slug_esc}" class="{scls} sync-nav-link">Sync{sync_dot}</a>"#,
            scls = if active_tab == "sync" { "active" } else { "" },
        )
    };
    let lib_href = if mode.is_static_export() {
        "/library".to_string()
    } else {
        format!("/library?t={slug_esc}")
    };

    let ro_strip = match mode {
        AccessMode::StaticExport { .. } => {
            r#"<div class="ro-strip">Static offline bundle exported from autocrank.</div>"#
        }
        AccessMode::ReadOnly => {
            r#"<div class="ro-strip">Read-only mode active. Mutating routes and automated worker controls are disabled at the server router.</div>"#
        }
        AccessMode::LocalEdit => "",
    };

    let hx_headers = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#" hx-headers='{{"X-Autocrank-Csrf":"{}"}}'"#,
            escape_html(csrf_token)
        )
    };

    let macros_json = katex_macros_json(ws, active_thread);
    let (initial_theme, custom_theme_style, color_scheme, editor_default, preview_width) =
        if mode.is_read_only() {
            let th = crate::settings::normalize_theme(ws.config.theme.as_deref())
                .unwrap_or_else(|| "default".to_string());
            (th, String::new(), "system", "auto", "wide")
        } else {
            let eff = crate::settings::load_effective_settings(ws);
            let style = if eff.theme == "custom" {
                eff.custom_theme.to_inline_css()
            } else {
                String::new()
            };
            (
                eff.theme,
                style,
                eff.color_scheme.as_str(),
                eff.editor_default.as_str(),
                eff.preview_width.as_str(),
            )
        };
    let wordmark_svg = inline_wordmark_svg();
    let stats_nav = if mode.is_read_only() {
        String::new()
    } else {
        let st_cls = if active_tab == "stats" { "active" } else { "" };
        format!(
            r#"<a href="/stats?t={slug_esc}" class="settings-nav-link {st_cls}" title="Stats" aria-label="Stats"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="18" y1="20" x2="18" y2="10"></line><line x1="12" y1="20" x2="12" y2="4"></line><line x1="6" y1="20" x2="6" y2="14"></line></svg><span class="settings-nav-label">Stats</span></a>"#
        )
    };
    let settings_nav = if mode.is_read_only() {
        String::new()
    } else {
        let set_cls = if active_tab == "settings" {
            "active"
        } else {
            ""
        };
        format!(
            r#"<a href="/settings?t={slug_esc}" class="settings-nav-link {set_cls}" title="Settings" aria-label="Settings"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="3"></circle><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"></path></svg><span class="settings-nav-label">Settings</span></a>"#
        )
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{initial_theme}" data-color-scheme="{color_scheme}" data-editor-default="{editor_default}" data-preview-width="{preview_width}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title} — autocrank</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  <link rel="icon" type="image/png" sizes="32x32" href="/assets/favicon-32.png" />
  <link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png" />
  <link rel="stylesheet" href="/assets/katex.min.css" />
  <link rel="stylesheet" href="/assets/app.css" />
  {custom_theme_style}
  <script src="/assets/htmx.min.js" defer></script>
  <script src="/assets/katex.min.js" defer></script>
  <script src="/assets/auto-render.min.js" defer></script>
  <script>
    window.AUTOCRANK_MACROS = {macros_json};
    window.__autocrankIsLibTreeEditing = function () {{
      if (document.querySelector('#lib-tree details.lib-add-ex[open]')) return true;
      var act = document.activeElement;
      if (!act || !act.closest) return false;
      return !!(
        act.closest('#lib-tree, #lib-search-form') &&
        (act.tagName === "INPUT" || act.tagName === "TEXTAREA" || act.tagName === "SELECT")
      );
    }};
    function renderAutocrankMath(root, extraMacros) {{
      if (typeof window.renderMathInElement !== "function") return;
      var macros = extraMacros
        ? Object.assign({{}}, window.AUTOCRANK_MACROS || {{}}, extraMacros)
        : (window.AUTOCRANK_MACROS || {{}});
      try {{
        window.renderMathInElement(root || document.body, {{
          delimiters: [
            {{ left: "$$", right: "$$", display: true }},
            {{ left: "\\[", right: "\\]", display: true }},
            {{ left: "$", right: "$", display: false }},
            {{ left: "\\(", right: "\\)", display: false }}
          ],
          ignoredClasses: ["ws-lean-col", "ws-diff-col", "diff-view", "sync-diff-code"],
          macros: macros,
          throwOnError: false,
          errorColor: "var(--muted)"
        }});
      }} catch (_) {{}}
    }}
    window.AUTOCRANK_MANUAL_MODE = false;
    function setViewMode(mode, persist) {{
      var el = document.getElementById("split-ws");
      if (!el) return;
      if (mode === "lean" && !el.querySelector(".ws-lean-col")) {{
        mode = el.hasAttribute("data-readonly") ? "preview" : (window.innerWidth >= 1720 ? "split" : "preview");
      }}
      el.setAttribute("data-view-mode", mode);
      document.querySelectorAll("[data-mode-btn]").forEach(function (b) {{
        b.classList.toggle("active", b.getAttribute("data-mode-btn") === mode);
      }});
      if (persist !== false) {{
        window.AUTOCRANK_MANUAL_MODE = true;
      }}
    }}
    function selectLeanFile(idx) {{
      var targetIdx = String(idx);
      var sel = document.getElementById("wb-lean-file-sel");
      if (sel && sel.value !== targetIdx) sel.value = targetIdx;
      document.querySelectorAll(".lean-file-panel").forEach(function (p) {{
        if (p.getAttribute("data-lean-file-idx") === targetIdx) p.removeAttribute("hidden");
        else p.setAttribute("hidden", "");
      }});
    }}
    function jumpToLeanLine(idx, line) {{
      selectLeanFile(idx);
      if (!line || line <= 0) return;
      var panel = document.querySelector('.lean-file-panel[data-lean-file-idx="' + String(idx) + '"]');
      if (!panel) return;
      var row = panel.querySelector('.lean-line[data-lean-line="' + String(line) + '"]');
      if (!row) return;
      row.scrollIntoView({{ block: "center", behavior: "smooth" }});
      row.classList.add("is-flash");
      setTimeout(function () {{ row.classList.remove("is-flash"); }}, 1100);
    }}
    function jumpToLeanTarget() {{
      var panel = document.querySelector(".lean-file-panel:not([hidden])");
      if (!panel) return;
      var idx = panel.getAttribute("data-lean-file-idx") || "0";
      var line = parseInt(panel.getAttribute("data-target-line") || "0", 10);
      if (line > 0) jumpToLeanLine(idx, line);
    }}
    function inspectLeanCheck(idx, line) {{
      setViewMode("lean", true);
      selectLeanFile(idx);
      if (line && line > 0) {{
        requestAnimationFrame(function () {{ jumpToLeanLine(idx, line); }});
      }}
    }}
    function applyResponsiveViewMode(force) {{
      var ws = document.getElementById("split-ws");
      if (!ws || ws.hasAttribute("data-readonly") || (!force && window.AUTOCRANK_MANUAL_MODE)) return;
      if (ws.hasAttribute("data-keep-editor")) {{
        setViewMode(window.innerWidth >= 1100 ? "split" : "edit", false);
        return;
      }}
      var pref = document.documentElement.getAttribute("data-editor-default") || "auto";
      if (pref === "preview" || pref === "split") {{
        setViewMode(pref, false);
        return;
      }}
      setViewMode(window.innerWidth >= 1720 ? "split" : "preview", false);
    }}
    function applyRailState(side, hidden, persist) {{
      var isLib = side === "lib";
      var shell = document.querySelector(isLib ? ".shell-lib" : ".shell-3col");
      if (!shell) return;
      var attr = side === "right" ? "data-hide-right" : "data-hide-left";
      if (hidden) shell.setAttribute(attr, "1");
      else shell.removeAttribute(attr);
      var sash = shell.querySelector('.sash[data-sash="' + side + '"]');
      if (sash) {{
        sash.classList.toggle("is-collapsed", !!hidden);
        sash.setAttribute("aria-expanded", hidden ? "false" : "true");
      }}
      if (persist) {{
        try {{ localStorage.setItem("autocrank_hide_" + side, hidden ? "1" : "0"); }} catch (_) {{}}
      }}
    }}
    function setRailWidth(side, px, persist) {{
      var isLib = side === "lib";
      var shell = document.querySelector(isLib ? ".shell-lib" : ".shell-3col");
      if (!shell) return;
      var rail = side === "right"
        ? shell.querySelector(":scope > .right-rail")
        : shell.querySelector(":scope > .left-rail");
      if (!rail) return;
      rail.style.width = px + "px";
      if (persist) {{
        try {{ localStorage.setItem("autocrank_" + side + "_w", String(px)); }} catch (_) {{}}
      }}
    }}
    function initDragSashes() {{
      var specs = [
        {{ shellSel: ".shell-3col", side: "left",  defW: 272, minW: 196, maxW: 440, dir: 1 }},
        {{ shellSel: ".shell-3col", side: "right", defW: 336, minW: 220, maxW: 480, dir: -1 }},
        {{ shellSel: ".shell-lib",  side: "lib",   defW: 296, minW: 210, maxW: 440, dir: 1 }}
      ];
      specs.forEach(function (sp) {{
        var shell = document.querySelector(sp.shellSel);
        if (!shell) return;
        var sash = shell.querySelector('.sash[data-sash="' + sp.side + '"]');
        var rail = sp.side === "right"
          ? shell.querySelector(":scope > .right-rail")
          : shell.querySelector(":scope > .left-rail");
        if (!sash || !rail) return;
        var tip = sash.querySelector(".sash-tip");
        var lastW = sp.defW;
        try {{
          var saved = parseInt(localStorage.getItem("autocrank_" + sp.side + "_w") || "", 10);
          if (!isNaN(saved) && saved >= sp.minW && saved <= sp.maxW) {{
            lastW = saved;
            setRailWidth(sp.side, saved, false);
          }} else if (window.innerWidth <= 1200 && sp.side === "right") {{
            lastW = 304;
            setRailWidth(sp.side, 304, false);
          }} else {{
            setRailWidth(sp.side, sp.defW, false);
          }}
        }} catch (_) {{
          setRailWidth(sp.side, sp.defW, false);
        }}
        if (sp.side === "lib") {{
          try {{
            applyRailState("lib", localStorage.getItem("autocrank_hide_lib") === "1", false);
          }} catch (_) {{}}
        }}
        sash.addEventListener("pointerdown", function (ev) {{
          if (ev.button !== 0) return;
          ev.preventDefault();
          try {{ if (sash.setPointerCapture) sash.setPointerCapture(ev.pointerId); }} catch (_) {{}}
          sash.classList.add("is-active");
          shell.classList.add("is-dragging");
          var attr = sp.side === "right" ? "data-hide-right" : "data-hide-left";
          var wasCollapsed = shell.hasAttribute(attr);
          var startX = ev.clientX;
          var startW = wasCollapsed ? 0 : rail.getBoundingClientRect().width;
          var moved = false;
          function onMove(e) {{
            var dx = (e.clientX - startX) * sp.dir;
            if (Math.abs(dx) > 3) moved = true;
            var rawW = startW + dx;
            if (rawW < 120) {{
              applyRailState(sp.side, true, true);
              if (tip) tip.textContent = "collapsed";
            }} else {{
              var clamped = Math.max(sp.minW, Math.min(sp.maxW, Math.round(rawW)));
              lastW = clamped;
              applyRailState(sp.side, false, true);
              setRailWidth(sp.side, clamped, true);
              if (tip) tip.textContent = clamped + "px";
            }}
          }}
          function onUp(e) {{
            try {{ if (sash.releasePointerCapture && e && e.pointerId != null) sash.releasePointerCapture(e.pointerId); }} catch (_) {{}}
            sash.classList.remove("is-active");
            shell.classList.remove("is-dragging");
            window.removeEventListener("pointermove", onMove);
            window.removeEventListener("pointerup", onUp);
            window.removeEventListener("pointercancel", onUp);
            if (!moved && wasCollapsed) {{
              applyRailState(sp.side, false, true);
              setRailWidth(sp.side, lastW, true);
            }}
          }}
          window.addEventListener("pointermove", onMove);
          window.addEventListener("pointerup", onUp);
          window.addEventListener("pointercancel", onUp);
        }});
        sash.addEventListener("dblclick", function () {{
          lastW = sp.defW;
          applyRailState(sp.side, false, true);
          setRailWidth(sp.side, sp.defW, true);
        }});
      }});
    }}
    function setRightRailTab(tab, persist) {{
      var bar = document.querySelector(".rr-tabs");
      if (!bar) return;
      var target = document.querySelector(".rr-panel[data-rr-panel='" + tab + "']");
      if (!target) return;
      document.querySelectorAll(".rr-tab[data-rr-tab]").forEach(function (b) {{
        var active = b.getAttribute("data-rr-tab") === tab;
        b.classList.toggle("active", active);
        b.setAttribute("aria-selected", active ? "true" : "false");
      }});
      document.querySelectorAll(".rr-panel[data-rr-panel]").forEach(function (p) {{
        p.classList.toggle("active", p.getAttribute("data-rr-panel") === tab);
      }});
      if (persist !== false) {{
        try {{ sessionStorage.setItem("autocrank_rr_tab", tab); }} catch (_) {{}}
      }}
    }}
    function jumpToRefereeReport() {{
      setRightRailTab("audit", true);
      var sec = document.getElementById("rr-referee-section");
      if (sec) sec.scrollIntoView({{ behavior: "smooth", block: "start" }});
    }}
    function initRightRailTabs() {{
      var bar = document.querySelector(".rr-tabs");
      if (!bar) return;
      var defTab = bar.getAttribute("data-default-tab") || "audit";
      var cardKind = bar.getAttribute("data-card-kind") || "claim";
      var chosen = defTab;
      try {{
        var saved = sessionStorage.getItem("autocrank_rr_tab");
        if (saved && document.querySelector(".rr-panel[data-rr-panel='" + saved + "']")) {{
          if (!(cardKind === "definition" && saved === "audit" && defTab !== "audit")) {{
            chosen = saved;
          }}
        }}
      }} catch (_) {{}}
      setRightRailTab(chosen, false);
    }}
    function toggleRail(side) {{
      var isLib = side === "lib";
      var shell = document.querySelector(isLib ? ".shell-lib" : ".shell-3col");
      if (!shell) return;
      var attr = side === "right" ? "data-hide-right" : "data-hide-left";
      var nextHidden = !shell.hasAttribute(attr);
      applyRailState(side, nextHidden, window.innerWidth > 1200 || isLib);
    }}
    function writeClipboardText(text) {{
      if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {{
        return navigator.clipboard.writeText(text).catch(function () {{
          return fallbackCopyText(text);
        }});
      }}
      return fallbackCopyText(text);
    }}
    function fallbackCopyText(text) {{
      return new Promise(function (resolve, reject) {{
        var ta = document.createElement("textarea");
        ta.value = String(text == null ? "" : text);
        ta.setAttribute("readonly", "");
        ta.style.position = "fixed";
        ta.style.opacity = "0";
        document.body.appendChild(ta);
        ta.select();
        var ok = false;
        try {{ ok = document.execCommand("copy"); }} catch (_) {{}}
        document.body.removeChild(ta);
        if (ok) resolve();
        else reject(new Error("copy failed"));
      }});
    }}
    function flashButtonLabel(btn, nextLabel, ms) {{
      if (!btn) return;
      if (!btn.dataset.origLabel) btn.dataset.origLabel = btn.textContent;
      if (btn._copyTimer) clearTimeout(btn._copyTimer);
      btn.textContent = nextLabel;
      if (ms > 0) {{
        btn._copyTimer = setTimeout(function () {{
          btn._copyTimer = null;
          if (btn.dataset.origLabel) btn.textContent = btn.dataset.origLabel;
        }}, ms);
      }}
    }}
    window.autocrankCopyText = function (btn, text, copiedLabel, ms) {{
      var doneLabel = copiedLabel || "Copied";
      var delay = typeof ms === "number" ? ms : 1500;
      return writeClipboardText(text).then(function () {{
        flashButtonLabel(btn, doneLabel, delay);
      }}).catch(function () {{
        flashButtonLabel(btn, "Copy failed", delay);
      }});
    }};
    function copyAutocrankRef(el, text) {{
      window.autocrankCopyText(el, text, "copied", 1100);
    }}
    function copyRefereePrompt(btn, url, copiedLabel) {{
      if (!btn || typeof fetch !== "function") return;
      var doneLabel = copiedLabel || "Copied blind prompt";
      flashButtonLabel(btn, "Loading...", 0);
      fetch(url, {{ cache: "no-store" }})
        .then(function (r) {{ if (!r.ok) throw new Error("fetch failed"); return r.text(); }})
        .then(function (txt) {{ return writeClipboardText(txt); }})
        .then(function () {{ flashButtonLabel(btn, doneLabel, 1600); }})
        .catch(function () {{ flashButtonLabel(btn, "Copy failed", 1600); }});
    }}
    function copyFidelityPrompt(btn, baseUrl, modeSelId, refInputId, errOutId) {{
      if (!btn || typeof fetch !== "function") return;
      var errEl = errOutId ? document.getElementById(errOutId) : null;
      if (errEl) {{ errEl.textContent = ""; errEl.hidden = true; }}
      var modeEl = modeSelId ? document.getElementById(modeSelId) : null;
      var refEl = refInputId ? document.getElementById(refInputId) : null;
      var mode = modeEl ? modeEl.value : "auto";
      var refVal = refEl ? refEl.value.trim() : "";
      var qs = [];
      if (mode && mode !== "auto") qs.push("mode=" + encodeURIComponent(mode));
      if (mode === "git" && refVal) qs.push("against=" + encodeURIComponent(refVal));
      var url = baseUrl + (qs.length ? "?" + qs.join("&") : "");
      flashButtonLabel(btn, "Loading...", 0);
      fetch(url, {{ cache: "no-store" }})
        .then(function (r) {{
          return r.text().then(function (txt) {{
            if (!r.ok) throw new Error(txt || ("HTTP " + r.status));
            return txt;
          }});
        }})
        .then(function (txt) {{ return writeClipboardText(txt); }})
        .then(function () {{ flashButtonLabel(btn, "Copied fidelity prompt", 1600); }})
        .catch(function (e) {{
          flashButtonLabel(btn, "Copy failed", 1600);
          if (errEl) {{
            errEl.textContent = (e && e.message) ? e.message : "Could not build fidelity prompt";
            errEl.hidden = false;
          }}
        }});
    }}
    document.addEventListener("click", function (ev) {{
      var t = ev.target && ev.target.closest ? ev.target : null;
      if (!t) return;
      var refEl = t.closest("[data-copy-ref]");
      if (refEl) {{
        copyAutocrankRef(refEl, refEl.getAttribute("data-copy-ref") || "");
        return;
      }}
      var promptBtn = t.closest("[data-copy-prompt-url]");
      if (promptBtn) {{
        copyRefereePrompt(
          promptBtn,
          promptBtn.getAttribute("data-copy-prompt-url") || "",
          promptBtn.getAttribute("data-copy-prompt-label") || ""
        );
        return;
      }}
      var fidBtn = t.closest("[data-copy-fidelity-url]");
      if (fidBtn) {{
        copyFidelityPrompt(
          fidBtn,
          fidBtn.getAttribute("data-copy-fidelity-url") || "",
          fidBtn.getAttribute("data-fid-mode-id") || "",
          fidBtn.getAttribute("data-fid-ref-id") || "",
          fidBtn.getAttribute("data-fid-err-id") || ""
        );
      }}
    }});
    function syncWorkbenchFidelityForm() {{
      var modeEl = document.getElementById("wb-fid-mode");
      if (!modeEl) return;
      var refEl = document.getElementById("wb-fid-ref");
      var runBtn = document.getElementById("wb-fid-run");
      var copyBtn = document.getElementById("wb-fid-copy");
      var hintEl = document.getElementById("wb-fid-hint");
      var errEl = document.getElementById("wb-fid-copy-err");
      var mode = modeEl.value || "auto";
      var hasAuto = modeEl.getAttribute("data-has-auto") === "1";
      var canGit = modeEl.getAttribute("data-can-git") === "1";
      if (refEl) refEl.hidden = (mode !== "git");
      var refVal = refEl ? refEl.value.trim() : "";
      var usable = mode === "auto" ? hasAuto : (mode === "git" ? refVal.length > 0 : true);
      if (runBtn) runBtn.disabled = !usable;
      if (copyBtn) copyBtn.disabled = !usable;
      if (hintEl) {{
        if (!usable && mode === "auto") {{
          hintEl.textContent = canGit
            ? "No prior statement edit or audited excerpt to compare yet. Edit the statement or select Specific git ref."
            : "No prior statement edit or audited excerpt to compare yet.";
          hintEl.hidden = false;
        }} else if (!usable && mode === "git") {{
          hintEl.textContent = "Enter a git revision (e.g. HEAD~1) to compare against.";
          hintEl.hidden = false;
        }} else {{
          hintEl.textContent = "";
          hintEl.hidden = true;
        }}
      }}
      if (errEl) {{
        errEl.textContent = "";
        errEl.hidden = true;
      }}
    }}
    document.addEventListener("change", function (ev) {{
      if (ev.target && ev.target.id === "wb-fid-mode") syncWorkbenchFidelityForm();
    }});
    document.addEventListener("input", function (ev) {{
      if (ev.target && ev.target.id === "wb-fid-ref") syncWorkbenchFidelityForm();
    }});
    function reloadPreservingScroll() {{
      try {{
        if (typeof window.autocrankBoardSaveRestore === "function") window.autocrankBoardSaveRestore();
        var p = document.querySelector(".ws-preview-col");
        var r = document.querySelector(".rr-body") || document.querySelector(".right-rail");
        sessionStorage.setItem("autocrank_scroll", JSON.stringify({{
          path: location.pathname + location.search,
          preview: p ? p.scrollTop : 0,
          right: r ? r.scrollTop : 0,
          win: window.scrollY || 0
        }}));
      }} catch (_) {{}}
      location.reload();
    }}
    window.AUTOCRANK_DIRTY = false;
    var pendingUnlinkForm = null;
    window.addEventListener("beforeunload", function (e) {{
      if (window.AUTOCRANK_DIRTY) {{
        e.preventDefault();
        e.returnValue = "";
      }}
    }});
    function showInlineSaveError(form, msg) {{
      var ta = form.querySelector('textarea[name="raw_text"]');
      var host = (ta && ta.parentElement) || form;
      var box = host.querySelector(".inline-save-alert");
      if (!box) {{
        box = document.createElement("div");
        box.className = "alert error inline-save-alert";
        box.setAttribute("role", "alert");
        var span = document.createElement("span");
        var closeBtn = document.createElement("button");
        closeBtn.type = "button";
        closeBtn.className = "btn-ghost ctrl-sm";
        closeBtn.setAttribute("aria-label", "Dismiss error");
        closeBtn.textContent = "×";
        closeBtn.addEventListener("click", function () {{ box.remove(); }});
        box.appendChild(span);
        box.appendChild(closeBtn);
        if (ta && ta.parentElement === host) host.insertBefore(box, ta);
        else host.prepend(box);
      }}
      var textEl = box.querySelector("span");
      if (textEl) textEl.textContent = msg;
      else box.textContent = msg;
    }}
    function clearInlineSaveError(form) {{
      var box = form.querySelector(".inline-save-alert");
      if (box) box.remove();
    }}
    function submitInlineSaveForm(form, submitter) {{
      if (form.dataset.inlineSaving === "1") return;
      form.dataset.inlineSaving = "1";
      clearInlineSaveError(form);
      var params = new URLSearchParams();
      try {{
        var fd = new FormData(form);
        fd.forEach(function (val, key) {{
          if (typeof val === "string") params.append(key, val);
        }});
      }} catch (_) {{}}
      if (submitter && submitter.name && submitter.form === form) {{
        var alreadyHas = false;
        params.forEach(function (v, k) {{
          if (k === submitter.name && v === (submitter.value || "")) alreadyHas = true;
        }});
        if (!alreadyHas) params.append(submitter.name, submitter.value || "");
      }}
      var submitBtns = Array.from(form.querySelectorAll('button[type="submit"], input[type="submit"]'));
      submitBtns.forEach(function (b) {{ b.disabled = true; }});
      if (typeof window.autocrankBusyStart === "function") window.autocrankBusyStart();
      fetch(form.action, {{
        method: "POST",
        headers: {{
          "Content-Type": "application/x-www-form-urlencoded;charset=UTF-8",
          "Accept": "application/json"
        }},
        body: params.toString(),
        cache: "no-store"
      }})
        .then(function (resp) {{
          return resp.text().then(function (txt) {{
            var parsed = null;
            try {{ parsed = txt ? JSON.parse(txt) : null; }} catch (_) {{}}
            return {{ ok: resp.ok, status: resp.status, body: parsed, raw: txt }};
          }});
        }})
        .then(function (res) {{
          form.dataset.inlineSaving = "0";
          if (typeof window.autocrankBusyEnd === "function") window.autocrankBusyEnd();
          if (res.ok && res.body && res.body.ok && res.body.redirect) {{
            window.AUTOCRANK_DIRTY = false;
            if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
            location.assign(res.body.redirect);
            return;
          }}
          submitBtns.forEach(function (b) {{ b.disabled = false; }});
          var msg = (res.body && typeof res.body.error === "string" && res.body.error)
            || (res.raw && res.raw.trim())
            || ("Save failed (HTTP " + res.status + ").");
          if (res.status === 403 && /csrf/i.test(msg)) {{
            msg = "Session expired after server restart. Copy your edits, reload the page, and save again.";
          }}
          showInlineSaveError(form, msg);
        }})
        .catch(function (err) {{
          form.dataset.inlineSaving = "0";
          if (typeof window.autocrankBusyEnd === "function") window.autocrankBusyEnd();
          submitBtns.forEach(function (b) {{ b.disabled = false; }});
          showInlineSaveError(form, "Save failed: " + (err && err.message ? err.message : String(err)));
        }});
    }}
    document.addEventListener("input", function (e) {{
      if (e.target && e.target.closest) {{
        if (e.target.closest("[data-no-dirty]")) return;
        var f = e.target.closest("form[method='post']");
        if (f && !f.hasAttribute("data-no-dirty")) {{
          window.AUTOCRANK_DIRTY = true;
        }}
      }}
    }});
    document.addEventListener("submit", function (e) {{
      if (e.defaultPrevented) return;
      var form = e.target;
      if (!form || !form.getAttribute) return;
      var msg = form.getAttribute("data-confirm-msg");
      if (msg && !window.confirm(msg)) {{
        e.preventDefault();
        return;
      }}
      if (form.getAttribute("data-inline-save") === "1" && typeof fetch === "function") {{
        e.preventDefault();
        submitInlineSaveForm(form, e.submitter || null);
        return;
      }}
      if (form.getAttribute("data-save-form") === "1") {{
        window.AUTOCRANK_DIRTY = false;
        return;
      }}
      if (form.classList && form.classList.contains("unlink-form") && form.dataset.confirmed !== "1") {{
        var dlg = document.getElementById("unlink-dialog");
        if (dlg && typeof dlg.showModal === "function") {{
          e.preventDefault();
          pendingUnlinkForm = form;
          var kind = form.getAttribute("data-unlink-kind") || "item";
          var label = form.getAttribute("data-unlink-label") || "";
          var titleEl = document.getElementById("unlink-dialog-title");
          var bodyEl = document.getElementById("unlink-dialog-body");
          if (titleEl) titleEl.textContent = "Unlink " + kind + "?";
          if (bodyEl) {{
            bodyEl.textContent = "Remove \"" + label + "\" from this card? This edits the card frontmatter and updates its Merkle hash."
              + (window.AUTOCRANK_DIRTY ? " Unsaved editor edits on this page will also be discarded." : "");
          }}
          dlg.showModal();
          return;
        }}
      }}
      if (
        window.AUTOCRANK_DIRTY
        && !form.hasAttribute("hx-post")
        && !form.hasAttribute("hx-get")
        && (!form.target || form.target === "_self")
        && form.dataset.confirmed !== "1"
      ) {{
        if (!window.confirm("You have unsaved edits on this page. Submitting will discard them. Continue?")) {{
          e.preventDefault();
          return;
        }}
      }}
      window.AUTOCRANK_DIRTY = false;
    }});
    document.addEventListener("keydown", function (e) {{
      if ((e.ctrlKey || e.metaKey) && e.key && e.key.toLowerCase() === "s") {{
        var openDlg = document.querySelector("dialog[open]");
        if (openDlg) return;
        var active = document.activeElement;
        var form = active && active.closest && active.closest('form[data-save-form="1"]');
        if (!form || form.closest("[hidden]")) {{
          form = null;
          var saveForms = document.querySelectorAll('form[data-save-form="1"]');
          for (var si = 0; si < saveForms.length; si++) {{
            if (!saveForms[si].closest("[hidden]")) {{
              form = saveForms[si];
              break;
            }}
          }}
        }}
        if (form) {{
          e.preventDefault();
          if (typeof form.requestSubmit === "function") form.requestSubmit();
          else {{
            window.AUTOCRANK_DIRTY = false;
            if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
            form.submit();
          }}
        }}
        return;
      }}
      if (!e.ctrlKey && !e.metaKey && !e.altKey && (e.key === "[" || e.key === "]")) {{
        var t = e.target;
        var tag = t && t.tagName ? t.tagName.toUpperCase() : "";
        var openDlg = document.querySelector("dialog[open]");
        if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || (t && t.isContentEditable) || openDlg) {{
          return;
        }}
        if (document.querySelector(".shell-3col")) {{
          e.preventDefault();
          toggleRail(e.key === "[" ? "left" : "right");
        }} else if (e.key === "[" && document.querySelector(".shell-lib")) {{
          e.preventDefault();
          toggleRail("lib");
        }}
      }}
    }});
    window.autocrankSyncLibraryThread = function () {{
      if (!document.body || document.body.hasAttribute("data-static-export") || location.protocol === "file:") return;
      if (!/^\/library(\/|$)/.test(location.pathname)) return;
      var sel = document.querySelector('header.topbar select[aria-label="Select thread"]');
      if (!sel) return;
      var urlT = null;
      try {{ urlT = new URLSearchParams(location.search || "").get("t"); }} catch (_) {{}}
      var saved = null;
      try {{ saved = sessionStorage.getItem("autocrank_last_thread"); }} catch (_) {{}}
      var target = (!window.__autocrankLibUrlSynced && urlT) ? urlT : (saved || urlT);
      window.__autocrankLibUrlSynced = true;
      if (!target) return;
      var valid = Array.from(sel.options).some(function (o) {{ return o.value === target; }});
      if (!valid) return;
      try {{ sessionStorage.setItem("autocrank_last_thread", target); }} catch (_) {{}}
      var enc = encodeURIComponent(target);
      sel.value = target;
      if (urlT && urlT !== target && window.history && typeof window.history.replaceState === "function") {{
        try {{
          var u = new URL(location.href);
          u.searchParams.set("t", target);
          window.history.replaceState(window.history.state, "", u.pathname + u.search + u.hash);
        }} catch (_) {{}}
      }}
      var selOpt = sel.options[sel.selectedIndex];
      var modeEl = document.querySelector("header.topbar .topbar-meta > span:first-child");
      if (selOpt && modeEl && selOpt.getAttribute("data-mode")) {{
        modeEl.textContent = selOpt.getAttribute("data-mode");
      }}
      var brand = document.querySelector("header.topbar a.brand");
      if (brand) brand.setAttribute("href", "/t/" + enc);
      document.querySelectorAll("header.topbar nav.nav a").forEach(function (a) {{
        var href = a.getAttribute("href") || "";
        if (/^\/t\/[^\/]+$/.test(href)) a.setAttribute("href", "/t/" + enc);
        else if (/^\/t\/[^\/]+\/graph$/.test(href)) a.setAttribute("href", "/t/" + enc + "/graph");
        else if (/^\/t\/[^\/]+\/ledger$/.test(href)) a.setAttribute("href", "/t/" + enc + "/ledger");
        else if (/^\/library(\?|$)/.test(href)) a.setAttribute("href", "/library?t=" + enc);
        else if (/^\/sync(\?|$)/.test(href)) a.setAttribute("href", "/sync?t=" + enc);
      }});
      document.querySelectorAll("header.topbar .topbar-right a").forEach(function (a) {{
        var href = a.getAttribute("href") || "";
        if (/^\/stats(\?|$)/.test(href)) a.setAttribute("href", "/stats?t=" + enc);
        else if (/^\/settings(\?|$)/.test(href)) a.setAttribute("href", "/settings?t=" + enc);
      }});
      var swarmOpen = document.getElementById("swarm-strip-open");
      if (swarmOpen) swarmOpen.setAttribute("href", "/t/" + enc + "/graph");
      document.querySelectorAll("input.js-active-thread").forEach(function (inp) {{
        inp.value = target;
      }});
      document.querySelectorAll("textarea[hx-post]").forEach(function (ta) {{
        var hp = ta.getAttribute("hx-post") || "";
        var nextHp = "/t/" + enc + "/api/preview-excerpt";
        if (/^\/t\/[^\/]+\/api\/preview-excerpt$/.test(hp) && hp !== nextHp) {{
          ta.setAttribute("hx-post", nextHp);
          if (window.htmx && typeof window.htmx.process === "function") window.htmx.process(ta);
        }}
      }});
    }};
    window.autocrankSwitchThread = function (sel) {{
      if (!sel || !sel.value) return;
      var next = sel.value;
      var enc = encodeURIComponent(next);
      var activeTab = sel.getAttribute("data-active-tab") || "";
      var isStatic = !!(document.body && document.body.hasAttribute("data-static-export")) || location.protocol === "file:";
      var p = location.pathname || "";

      if ((activeTab === "library" || /^\/library(\/|$)/.test(p)) && !isStatic && typeof window.autocrankSyncLibraryThread === "function") {{
        try {{ sessionStorage.setItem("autocrank_last_thread", next); }} catch (_) {{}}
        window.autocrankSyncLibraryThread();
        return;
      }}

      if (window.AUTOCRANK_DIRTY) {{
        if (!window.confirm("You have unsaved edits. Discard them and switch threads?")) {{
          var curOpt = sel.querySelector("option[selected]");
          if (curOpt) sel.value = curOpt.value;
          return;
        }}
        window.AUTOCRANK_DIRTY = false;
      }}

      if (!isStatic) {{
        try {{ sessionStorage.setItem("autocrank_last_thread", next); }} catch (_) {{}}
      }}

      var dest;
      if (isStatic) {{
        var pref = sel.getAttribute("data-static-prefix") || "";
        if (activeTab === "graph") dest = pref + "t/" + enc + "/graph/index.html";
        else if (activeTab === "ledger") dest = pref + "t/" + enc + "/ledger/index.html";
        else if (/\/notes(\/|$)/.test(p)) dest = pref + "t/" + enc + "/notes/index.html";
        else dest = pref + "t/" + enc + "/index.html";
      }} else if (activeTab === "graph" || p === "/graph" || /^\/t\/[^\/]+\/graph\/?$/.test(p)) {{
        dest = "/t/" + enc + "/graph";
      }} else if (activeTab === "ledger" || /^\/t\/[^\/]+\/ledger\/?$/.test(p)) {{
        dest = "/t/" + enc + "/ledger";
      }} else if (/^\/t\/[^\/]+\/notes\/?$/.test(p)) {{
        dest = "/t/" + enc + "/notes";
      }} else if (/^\/t\/[^\/]+\/routes\/?$/.test(p)) {{
        dest = "/t/" + enc + "/routes";
      }} else if (activeTab === "settings" || activeTab === "stats" || activeTab === "sync" || /^\/(settings|stats|sync)\/?$/.test(p)) {{
        var sp = new URLSearchParams(location.search || "");
        sp.set("t", next);
        sp.delete("msg");
        sp.delete("err");
        dest = p + "?" + sp.toString() + (location.hash || "");
      }} else {{
        dest = "/t/" + enc;
      }}

      if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
      window.location = dest;
    }};
    document.addEventListener("DOMContentLoaded", function () {{
      if (document.body && !document.body.hasAttribute("data-static-export") && location.protocol !== "file:") {{
        var tm = location.pathname.match(/^\/t\/([^\/]+)/);
        if (tm && tm[1]) {{
          try {{ sessionStorage.setItem("autocrank_last_thread", decodeURIComponent(tm[1])); }} catch (_) {{}}
        }} else {{
          var qt = new URLSearchParams(location.search || "").get("t");
          if (qt) {{
            try {{ sessionStorage.setItem("autocrank_last_thread", qt); }} catch (_) {{}}
          }}
          window.autocrankSyncLibraryThread();
        }}
      }}
      renderAutocrankMath(document.body);
      initRightRailTabs();
      initDragSashes();
      var isHalfScreen = window.innerWidth <= 1200 && window.innerWidth > 820;
      var shell = document.querySelector(".shell-3col");
      if (shell) {{
        if (isHalfScreen) {{
          applyRailState("left", true, false);
          applyRailState("right", false, false);
        }} else {{
          try {{
            applyRailState("left", localStorage.getItem("autocrank_hide_left") === "1", false);
            applyRailState("right", localStorage.getItem("autocrank_hide_right") === "1", false);
          }} catch (_) {{
            applyRailState("left", false, false);
            applyRailState("right", false, false);
          }}
        }}
      }}
      applyResponsiveViewMode();
      window.addEventListener("resize", function () {{ applyResponsiveViewMode(); }});
      var dlg = document.getElementById("unlink-dialog");
      if (dlg) {{
        var cancelBtn = document.getElementById("unlink-cancel");
        var confirmBtn = document.getElementById("unlink-confirm");
        if (cancelBtn) cancelBtn.addEventListener("click", function () {{ pendingUnlinkForm = null; dlg.close(); }});
        if (confirmBtn) confirmBtn.addEventListener("click", function () {{
          var f = pendingUnlinkForm;
          pendingUnlinkForm = null;
          dlg.close();
          if (f) {{
            f.dataset.confirmed = "1";
            if (typeof f.requestSubmit === "function") f.requestSubmit();
            else {{
              window.AUTOCRANK_DIRTY = false;
              if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
              f.submit();
            }}
          }}
        }});
        dlg.addEventListener("click", function (ev) {{
          if (ev.target === dlg) {{ pendingUnlinkForm = null; dlg.close(); }}
        }});
      }}
      try {{
        var rawSc = sessionStorage.getItem("autocrank_scroll");
        if (rawSc) {{
          sessionStorage.removeItem("autocrank_scroll");
          var sc = JSON.parse(rawSc);
          if (sc && sc.path === location.pathname + location.search) {{
            var p = document.querySelector(".ws-preview-col");
            var r = document.querySelector(".rr-body") || document.querySelector(".right-rail");
            if (p && sc.preview) p.scrollTop = sc.preview;
            if (r && sc.right) r.scrollTop = sc.right;
            if (sc.win) window.scrollTo(0, sc.win);
          }}
        }}
      }} catch (_) {{}}
      {live_sync_script}
      {swarm_poll_script}
      var stripLogs = document.getElementById("swarm-strip-logs");
      if (stripLogs) {{
        stripLogs.addEventListener("click", function () {{
          if (typeof window.autocrankBoardToggleLogs === "function") {{
            window.autocrankBoardToggleLogs();
          }}
        }});
      }}
      function parseStripJson(r) {{
        return r.text().then(function (txt) {{
          try {{
            return {{ ok: r.ok, status: r.status, body: txt ? JSON.parse(txt) : null }};
          }} catch (_) {{
            var msg = (txt || "").trim();
            if (r.status === 403 && /csrf/i.test(msg)) {{
              msg = "Session expired after server restart. Reload the page and try again.";
            }}
            return {{ ok: r.ok, status: r.status, body: {{ error: msg || ("HTTP " + r.status) }} }};
          }}
        }});
      }}
      function showStripError(msg) {{
        var strip = document.getElementById("swarm-strip");
        var metaEl = document.getElementById("swarm-strip-meta");
        if (strip) {{
          strip.hidden = false;
          strip.classList.add("tone-error");
        }}
        if (metaEl) metaEl.textContent = msg || "Request failed.";
      }}
      var stripCancel = document.getElementById("swarm-strip-cancel");
      if (stripCancel) {{
        stripCancel.addEventListener("click", function () {{
          var run = window.__autocrankLastSwarmRun;
          if (!run || !run.id) return;
          stripCancel.disabled = true;
          fetch("/api/swarm/" + encodeURIComponent(run.id) + "/cancel", {{
            method: "POST",
            headers: {{ "X-Autocrank-Csrf": window.AUTOCRANK_CSRF || "" }}
          }})
            .then(parseStripJson)
            .then(function (res) {{
              stripCancel.disabled = false;
              if (!res.ok) {{
                showStripError((res.body && res.body.error) || ("Cancel failed (HTTP " + res.status + ")"));
                return;
              }}
              if (res.body) {{
                if (typeof window.autocrankBoardOnSwarmUpdate === "function") {{
                  window.autocrankBoardOnSwarmUpdate(res.body);
                }} else {{
                  window.autocrankSyncSwarmIndicator(res.body);
                }}
              }}
            }})
            .catch(function (err) {{
              stripCancel.disabled = false;
              showStripError("Cancel failed: " + err);
            }});
        }});
      }}
      var stripRefresh = document.getElementById("swarm-strip-refresh");
      if (stripRefresh) {{
        stripRefresh.addEventListener("click", function () {{
          if (typeof window.autocrankBoardSaveRestore === "function") {{
            window.autocrankBoardSaveRestore();
          }}
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
          window.location.reload();
        }});
      }}
      var stripDismiss = document.getElementById("swarm-strip-dismiss");
      if (stripDismiss) {{
        stripDismiss.addEventListener("click", function () {{
          stripDismiss.disabled = true;
          fetch("/api/swarm/dismiss", {{
            method: "POST",
            headers: {{ "X-Autocrank-Csrf": window.AUTOCRANK_CSRF || "" }}
          }})
            .then(parseStripJson)
            .then(function (res) {{
              stripDismiss.disabled = false;
              if (!res.ok) {{
                showStripError((res.body && res.body.error) || ("Dismiss failed (HTTP " + res.status + ")"));
                return;
              }}
              if (typeof window.autocrankBoardOnSwarmUpdate === "function") {{
                window.autocrankBoardOnSwarmUpdate(null);
              }} else {{
                window.autocrankSyncSwarmIndicator(null);
              }}
            }})
            .catch(function (err) {{
              stripDismiss.disabled = false;
              showStripError("Dismiss failed: " + err);
            }});
        }});
      }}
    }});
    window.AUTOCRANK_CSRF = {csrf_json};
    (function () {{
      var BUSY_CYCLE_MS = 1300;
      var NAV_CYCLE_MS = 650;
      var DELAY_MS = 250;
      var NAV_KEY = "autocrank_crank_nav";
      var root = document.documentElement;
      var busyCount = 0;
      var busyTimer = null;
      var finishTimer = null;
      var isFinishing = false;
      var activeCycleMs = BUSY_CYCLE_MS;
      var spinOrigin = 0;
      var boundRotor = null;

      function reducedMotion() {{
        return !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);
      }}

      function getRotor() {{
        return document.querySelector(".brand-logo .brand-o-rotor");
      }}

      function clearFinishTimer() {{
        if (finishTimer) {{
          clearTimeout(finishTimer);
          finishTimer = null;
        }}
      }}

      function clearSpinVisuals() {{
        clearFinishTimer();
        isFinishing = false;
        activeCycleMs = BUSY_CYCLE_MS;
        spinOrigin = 0;
        root.classList.remove("is-busy");
        root.style.removeProperty("--crank-dur");
        root.style.removeProperty("--crank-delay");
        root.style.removeProperty("--crank-iters");
      }}

      function resetAll() {{
        busyCount = 0;
        if (busyTimer) {{
          clearTimeout(busyTimer);
          busyTimer = null;
        }}
        clearSpinVisuals();
      }}

      function onRotorEnd(ev) {{
        if (ev && ev.animationName && ev.animationName !== "autocrank-crank-flywheel") return;
        if (!isFinishing) return;
        clearSpinVisuals();
      }}

      function bindRotorEnd() {{
        var r = getRotor();
        if (!r || r === boundRotor) return r;
        if (boundRotor) boundRotor.removeEventListener("animationend", onRotorEnd);
        boundRotor = r;
        boundRotor.addEventListener("animationend", onRotorEnd);
        return boundRotor;
      }}

      function scheduleFinishFallback(ms) {{
        clearFinishTimer();
        finishTimer = setTimeout(function () {{
          finishTimer = null;
          if (isFinishing) clearSpinVisuals();
        }}, Math.max(80, ms) + 250);
      }}

      function getLivePhaseMs() {{
        var r = getRotor();
        if (r && typeof r.getAnimations === "function") {{
          try {{
            var anims = r.getAnimations();
            for (var i = 0; i < anims.length; i++) {{
              if (anims[i].animationName === "autocrank-crank-flywheel" && anims[i].effect) {{
                var timing = anims[i].effect.getComputedTiming();
                if (timing && typeof timing.progress === "number" && !isNaN(timing.progress)) {{
                  return {{
                    iter: Math.floor(timing.currentIteration || 0),
                    phaseMs: Math.round(timing.progress * activeCycleMs),
                    progress: timing.progress
                  }};
                }}
              }}
            }}
          }} catch (_) {{}}
        }}
        if (spinOrigin > 0) {{
          var elapsed = Math.max(0, Date.now() - spinOrigin);
          var phaseMs = elapsed % activeCycleMs;
          return {{
            iter: Math.floor(elapsed / activeCycleMs),
            phaseMs: phaseMs,
            progress: phaseMs / activeCycleMs
          }};
        }}
        return null;
      }}

      function engageInfiniteSpin() {{
        if (reducedMotion()) return;
        clearFinishTimer();
        if (root.classList.contains("is-busy")) {{
          isFinishing = false;
          root.style.removeProperty("--crank-iters");
          if (!spinOrigin) spinOrigin = Date.now();
          bindRotorEnd();
          return;
        }}
        isFinishing = false;
        activeCycleMs = BUSY_CYCLE_MS;
        spinOrigin = Date.now();
        root.style.removeProperty("--crank-dur");
        root.style.removeProperty("--crank-delay");
        root.style.removeProperty("--crank-iters");
        root.classList.add("is-busy");
        bindRotorEnd();
      }}

      function finishCurrentTurn() {{
        if (!root.classList.contains("is-busy")) return;
        if (reducedMotion()) {{
          clearSpinVisuals();
          return;
        }}
        var r = bindRotorEnd();
        var live = getLivePhaseMs();
        if (!r || !live) {{
          clearSpinVisuals();
          return;
        }}
        isFinishing = true;
        root.style.setProperty("--crank-iters", String(live.iter + 1));
        scheduleFinishFallback(Math.max(0, activeCycleMs - live.phaseMs));
      }}

      // Synchronous cross-page handoff before first paint so full-page navigations
      // smoothly complete at least one crisp revolution without snapping back to 0deg.
      try {{
        var rawNav = sessionStorage.getItem(NAV_KEY);
        if (rawNav) {{
          sessionStorage.removeItem(NAV_KEY);
          if (!reducedMotion()) {{
            var parsed = JSON.parse(rawNav);
            var now = Date.now();
            var t0 = parsed && typeof parsed.t === "number" ? parsed.t : NaN;
            var navAt = parsed && typeof parsed.navAt === "number" ? parsed.navAt : t0;
            var cMs = parsed && typeof parsed.cycle === "number" && parsed.cycle > 0 && parsed.cycle <= 3000
              ? parsed.cycle
              : NAV_CYCLE_MS;
            var elapsed = now - t0;
            if (!isNaN(t0) && elapsed >= 0 && elapsed < 30000) {{
              var phase = elapsed % cMs;
              var sinceNav = Math.max(0, now - navAt);
              var rem = cMs - phase;
              var iters = (sinceNav + rem < Math.round(cMs * 0.7)) ? 2 : 1;
              activeCycleMs = cMs;
              spinOrigin = now - phase;
              isFinishing = true;
              root.style.setProperty("--crank-dur", cMs + "ms");
              root.style.setProperty("--crank-delay", "-" + phase + "ms");
              root.style.setProperty("--crank-iters", String(iters));
              root.classList.add("is-busy");
              scheduleFinishFallback((iters * cMs) - phase);
            }}
          }}
        }}
      }} catch (_) {{}}

      document.addEventListener("DOMContentLoaded", function () {{
        var r = bindRotorEnd();
        if (isFinishing && r && typeof r.getAnimations === "function") {{
          try {{
            var anims = r.getAnimations();
            for (var i = 0; i < anims.length; i++) {{
              if (anims[i].animationName === "autocrank-crank-flywheel" && anims[i].playState === "finished") {{
                clearSpinVisuals();
                break;
              }}
            }}
          }} catch (_) {{}}
        }}
      }});

      window.autocrankBusyNav = function () {{
        if (reducedMotion()) return;
        var now = Date.now();
        var live = root.classList.contains("is-busy") ? getLivePhaseMs() : null;
        var phaseInNav = live ? Math.round(live.progress * NAV_CYCLE_MS) : 0;
        var origin = now - phaseInNav;
        try {{
          sessionStorage.setItem(NAV_KEY, JSON.stringify({{ t: origin, navAt: now, cycle: NAV_CYCLE_MS }}));
        }} catch (_) {{}}
        if (busyTimer) {{
          clearTimeout(busyTimer);
          busyTimer = null;
        }}
        clearFinishTimer();
        isFinishing = false;
        if (root.classList.contains("is-busy") && activeCycleMs === NAV_CYCLE_MS) {{
          spinOrigin = origin;
          root.style.removeProperty("--crank-iters");
          bindRotorEnd();
        }} else {{
          activeCycleMs = NAV_CYCLE_MS;
          spinOrigin = origin;
          root.style.setProperty("--crank-dur", NAV_CYCLE_MS + "ms");
          if (phaseInNav > 0) root.style.setProperty("--crank-delay", "-" + phaseInNav + "ms");
          else root.style.removeProperty("--crank-delay");
          root.style.removeProperty("--crank-iters");
          root.classList.add("is-busy");
          bindRotorEnd();
        }}
      }};

      window.autocrankBusyStart = function () {{
        busyCount++;
        if (reducedMotion()) return;
        if (busyTimer || (root.classList.contains("is-busy") && !isFinishing)) return;
        busyTimer = setTimeout(function () {{
          busyTimer = null;
          if (busyCount > 0) engageInfiniteSpin();
        }}, DELAY_MS);
      }};

      window.autocrankBusyEnd = function () {{
        if (busyCount > 0) busyCount--;
        if (busyCount === 0) {{
          if (busyTimer) {{
            clearTimeout(busyTimer);
            busyTimer = null;
          }}
          if (root.classList.contains("is-busy") && !isFinishing) {{
            finishCurrentTurn();
          }}
        }}
      }};

      window.addEventListener("pageshow", function (ev) {{
        if (ev && ev.persisted) {{
          try {{ sessionStorage.removeItem(NAV_KEY); }} catch (_) {{}}
          resetAll();
        }}
      }});
      document.addEventListener("htmx:beforeRequest", function () {{ window.autocrankBusyStart(); }});
      document.addEventListener("htmx:afterRequest", function () {{ window.autocrankBusyEnd(); }});
      document.addEventListener("submit", function (ev) {{
        if (!ev.defaultPrevented && ev.target && ev.target.tagName === "FORM") {{
          if (ev.target.target && ev.target.target !== "_self") return;
          window.autocrankBusyNav();
        }}
      }});
    }})();
    window.autocrankClassifySwarm = function (run) {{
      if (!run || !Array.isArray(run.cards) || !run.cards.length) return null;
      var cards = run.cards;
      var activeCt = 0, doneCt = 0, landedCt = 0, passedCt = 0, reviewCt = 0;
      var gapCt = 0, abstainedCt = 0, conflictCt = 0, falsifiedCt = 0, failedCt = 0, cancelledCt = 0;
      for (var i = 0; i < cards.length; i++) {{
        var p = cards[i] && cards[i].phase;
        if (p === "queued" || p === "falsifying" || p === "developing" || p === "checking" || p === "refereeing") {{
          activeCt++;
        }} else {{
          doneCt++;
          if (p === "landed") landedCt++;
          else if (p === "passed") passedCt++;
          else if (p === "review_required") reviewCt++;
          else if (p === "gap") gapCt++;
          else if (p === "abstained") abstainedCt++;
          else if (p === "conflict") conflictCt++;
          else if (p === "falsified") falsifiedCt++;
          else if (p === "failed") failedCt++;
          else if (p === "cancelled") cancelledCt++;
        }}
      }}
      var isSingle = cards.length === 1;
      var singleCard = isSingle ? (cards[0].card || cards[0].key || "card") : "";
      var singleOpenUp = isSingle && Array.isArray(cards[0].open_upstream_deps) && cards[0].open_upstream_deps.length > 0;
      if (run.active) {{
        var liveParts = [activeCt + " active", doneCt + "/" + cards.length + " done"];
        if (run.dev_driver) liveParts.push(run.dev_driver);
        return {{
          tone: "live",
          churning: true,
          title: isSingle ? ("Cooking " + singleCard) : "Cooking frontier",
          meta: liveParts.join(" · ")
        }};
      }}
      var okCt = landedCt + passedCt;
      if (okCt === cards.length) {{
        var okMeta = landedCt === cards.length
          ? (singleOpenUp ? "landed (DEPS)" : (landedCt + "/" + cards.length + " landed"))
          : (passedCt === cards.length
              ? (singleOpenUp ? "passed (DEPS)" : (passedCt + "/" + cards.length + " passed"))
              : (landedCt + " landed · " + passedCt + " passed"));
        return {{
          tone: "success",
          churning: false,
          title: isSingle ? ("Cook complete · " + singleCard) : "Cook complete",
          meta: okMeta
        }};
      }}
      var summary = [];
      if (landedCt > 0) summary.push(landedCt + " landed");
      if (passedCt > 0) summary.push(passedCt + " passed");
      if (reviewCt > 0) summary.push(reviewCt + " review");
      if (falsifiedCt > 0) summary.push(falsifiedCt + " falsified");
      if (failedCt > 0) summary.push(failedCt + " failed");
      if (gapCt > 0) summary.push(gapCt + " gap");
      if (abstainedCt > 0) summary.push(abstainedCt + " abstained");
      if (conflictCt > 0) summary.push(conflictCt + " conflict");
      if (cancelledCt > 0 && cancelledCt < cards.length) summary.push(cancelledCt + " cancelled");
      if (failedCt > 0 || falsifiedCt > 0) {{
        return {{
          tone: "error",
          churning: false,
          title: isSingle ? ("Cook failed · " + singleCard) : "Cook failed",
          meta: summary.join(" · ")
        }};
      }}
      if (reviewCt > 0 || gapCt > 0 || abstainedCt > 0 || conflictCt > 0) {{
        var warnTitle = reviewCt > 0
          ? "Cook finished · review required"
          : "Cook finished · needs attention";
        return {{ tone: "warning", churning: false, title: warnTitle, meta: summary.join(" · ") }};
      }}
      return {{
        tone: "muted",
        churning: false,
        title: isSingle ? ("Cook cancelled · " + singleCard) : "Cook cancelled",
        meta: okCt + "/" + cards.length + " completed"
      }};
    }};
    window.autocrankSyncSwarmIndicator = function (run) {{
      window.__autocrankLastSwarmRun = run || null;
      var strip = document.getElementById("swarm-strip");
      if (!strip) return;
      var info = window.autocrankClassifySwarm(run);
      if (!info) {{
        strip.hidden = true;
        strip.className = "swarm-strip";
        if (typeof window.autocrankSyncCookingPans === "function") window.autocrankSyncCookingPans();
        return;
      }}
      strip.className = "swarm-strip tone-" + info.tone + (info.churning ? " is-churning" : "");
      var titleEl = document.getElementById("swarm-strip-title");
      var metaEl = document.getElementById("swarm-strip-meta");
      if (titleEl) titleEl.textContent = info.title;
      if (metaEl) metaEl.textContent = info.meta;

      var onBoard = !!document.getElementById("cb-swarm-drawer");
      var cancelBtn = document.getElementById("swarm-strip-cancel");
      var openBtn = document.getElementById("swarm-strip-open");
      var logsBtn = document.getElementById("swarm-strip-logs");
      var refreshBtn = document.getElementById("swarm-strip-refresh");
      var dismissBtn = document.getElementById("swarm-strip-dismiss");
      if (cancelBtn) cancelBtn.hidden = !info.churning;
      if (openBtn) openBtn.hidden = onBoard;
      if (logsBtn) {{
        logsBtn.hidden = !onBoard;
        var logsOpen = onBoard && typeof window.autocrankBoardIsLogsOpen === "function" && window.autocrankBoardIsLogsOpen();
        logsBtn.textContent = logsOpen ? "Hide logs" : "Open logs";
        logsBtn.setAttribute("aria-expanded", logsOpen ? "true" : "false");
      }}
      if (refreshBtn) refreshBtn.hidden = info.churning || !onBoard || info.tone === "muted";
      if (dismissBtn) dismissBtn.hidden = info.churning;
      strip.hidden = false;
      if (typeof window.autocrankSyncCookingPans === "function") window.autocrankSyncCookingPans();
    }};
    document.addEventListener("htmx:confirm", function (e) {{
      var elt = e.detail && e.detail.elt;
      if (elt && elt.getAttribute && elt.getAttribute("data-compile-warn-dirty") === "1" && window.AUTOCRANK_DIRTY) {{
        if (!window.confirm("You have unsaved edits in this file. Compiling uses the last saved version on disk. Continue?")) {{
          e.preventDefault();
        }}
      }}
    }});
    document.addEventListener("htmx:beforeRequest", function (e) {{
      var elt = e.detail && e.detail.elt;
      if (elt && elt.getAttribute && elt.getAttribute("data-compile-pdf-btn") === "1") {{
        var targetSel = elt.getAttribute("hx-target");
        var out = targetSel ? document.querySelector(targetSel) : null;
        if (out) out.innerHTML = '<span class="muted">Compiling...</span>';
      }}
    }});
    document.addEventListener("toggle", function (e) {{
      var d = e.target;
      if (!d || !d.classList || !d.classList.contains("pdf-drawer") || !d.open) return;
      var fr = d.querySelector("iframe.pdf-frame[data-pdf-src]");
      if (fr && !fr.getAttribute("src")) {{
        fr.setAttribute("src", fr.getAttribute("data-pdf-src") || "");
        fr.removeAttribute("data-pdf-deferred");
      }}
    }}, true);
    document.addEventListener("autocrank:pdf-compiled", function (e) {{
      var pdfUrl = e && e.detail && e.detail.pdfUrl;
      if (!pdfUrl) return;
      var bustUrl = pdfUrl + (pdfUrl.indexOf("?") === -1 ? "?" : "&") + "t=" + Date.now() + '#navpanes=0&pagemode=none';
      var noteWrap = document.getElementById("note-pdf-wrap");
      if (noteWrap) {{
        var nFrame = noteWrap.querySelector("iframe.pdf-frame");
        if (nFrame) {{
          nFrame.src = bustUrl;
        }} else {{
          var placeholder = noteWrap.querySelector(".note-pdf-empty");
          if (placeholder) placeholder.remove();
          var fr = document.createElement("iframe");
          fr.className = "pdf-frame";
          fr.style.flex = "1";
          fr.style.height = "100%";
          fr.title = noteWrap.getAttribute("data-pdf-title") || "PDF preview";
          fr.src = bustUrl;
          noteWrap.appendChild(fr);
        }}
        return;
      }}
      var drawer = document.querySelector("details.pdf-drawer");
      if (drawer) {{
        var rawLink = drawer.querySelector("[data-pdf-raw-link]");
        if (rawLink) {{
          rawLink.href = pdfUrl;
          rawLink.hidden = false;
        }}
        var wbEmpty = drawer.querySelector(".pdf-drawer-empty");
        if (wbEmpty) wbEmpty.remove();
        var wFrame = drawer.querySelector("iframe.pdf-frame");
        if (wFrame) {{
          wFrame.setAttribute("data-pdf-src", bustUrl);
          if (drawer.open || !wFrame.hasAttribute("data-pdf-deferred")) {{
            wFrame.src = bustUrl;
          }}
        }} else {{
          var wfr = document.createElement("iframe");
          wfr.className = "pdf-frame";
          wfr.title = "PDF preview";
          wfr.src = bustUrl;
          drawer.appendChild(wfr);
        }}
      }}
    }});
    document.addEventListener("htmx:afterSwap", function (e) {{
      renderAutocrankMath(e.detail && e.detail.target);
      if (typeof window.autocrankSyncCookingPans === "function") window.autocrankSyncCookingPans();
    }});
    document.addEventListener("htmx:responseError", function (e) {{
      var xhr = e.detail && e.detail.xhr;
      var status = xhr ? xhr.status : 0;
      var raw = xhr && typeof xhr.responseText === "string" ? xhr.responseText.trim() : "";
      var msg = raw;
      if (raw && raw.charAt(0) === "{{") {{
        try {{
          var parsed = JSON.parse(raw);
          if (parsed && typeof parsed.error === "string") msg = parsed.error;
        }} catch (_) {{}}
      }}
      if (status === 403 && (!msg || /csrf/i.test(msg))) {{
        msg = "Session expired after server restart. Reload the page and try again.";
      }}
      if (!msg) msg = status ? ("Request failed (HTTP " + status + ").") : "Request failed.";
      var target = e.detail && e.detail.target;
      if (target) {{
        var box = document.createElement("span");
        box.className = "small";
        box.style.color = "var(--error)";
        box.setAttribute("role", "alert");
        box.textContent = msg;
        target.replaceChildren(box);
      }} else {{
        var frame = document.querySelector(".app-frame");
        if (frame) {{
          var banner = document.getElementById("htmx-err-banner");
          if (!banner) {{
            banner = document.createElement("div");
            banner.id = "htmx-err-banner";
            banner.className = "alert error";
            banner.setAttribute("role", "alert");
            banner.style.margin = "0";
            banner.style.borderRadius = "0";
            var topbar = frame.querySelector(".topbar");
            if (topbar && topbar.nextSibling) frame.insertBefore(banner, topbar.nextSibling);
            else frame.prepend(banner);
          }}
          banner.textContent = msg;
        }}
      }}
    }});
    {cook_pan_script}
    {soft_nav_script}
  </script>
</head>
<body{hx_headers}{static_attr}>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <a href="/t/{slug_esc}" class="brand" aria-label="autocrank">{wordmark_svg}</a>
        <span class="vsep"></span>
        <select aria-label="Select thread" data-active-tab="{active_tab_esc}" data-static-prefix="" onchange="window.autocrankSwitchThread(this)">
          {thread_opts}
        </select>
        {new_thread_pop}
        <nav class="nav" aria-label="Main navigation">
          <a href="/t/{slug_esc}" class="{wb_cls}">Workbench</a>
          <a href="/t/{slug_esc}/graph" class="{gr_cls}">Board</a>
          <a href="/t/{slug_esc}/ledger" class="{led_cls}">Conventions</a>
          <a href="{lib_href}" class="{lib_cls}">Library</a>
          {sync_nav}
        </nav>
      </div>
      <div class="topbar-right small muted tabular">
        <span class="topbar-meta"><span>{tmode}</span><span>&middot;</span><span>{mode_label}</span></span>
        {stats_nav}
        {settings_nav}
      </div>
    </header>
    {ro_strip}
    {swarm_strip}
    {sync_banner}
    {body_inner}
  </div>
  {unlink_dialog}
</body>
</html>"#,
        title = escape_html(title),
        macros_json = macros_json,
        cook_pan_script = COOK_PAN_SCRIPT,
        soft_nav_script = SOFT_NAV_SCRIPT,
        hx_headers = hx_headers,
        static_attr = if mode.is_static_export() {
            r#" data-static-export="1""#
        } else {
            ""
        },
        slug_esc = slug_esc,
        active_tab_esc = escape_html(active_tab),
        thread_opts = thread_opts,
        wb_cls = if active_tab == "workbench" {
            "active"
        } else {
            ""
        },
        gr_cls = if active_tab == "graph" { "active" } else { "" },
        led_cls = if active_tab == "ledger" { "active" } else { "" },
        lib_cls = if active_tab == "library" {
            "active"
        } else {
            ""
        },
        sync_nav = sync_nav,
        new_thread_pop = new_thread_pop,
        tmode = active_thread.config.mode,
        live_sync_script = if mode.is_static_export()
            || active_tab == "sync"
            || active_tab == "settings"
        {
            ""
        } else {
            r#"if (typeof fetch === "function" && location.protocol !== "file:") {
        var lastFp = null;
        var pollTimer = null;
        window.__autocrankPendingReload = false;
        function isSwarmLogOpen() {
          var sp = document.getElementById("cb-swarm-log-pane");
          var sd = document.getElementById("cb-swarm-drawer");
          return !!(sp && !sp.hidden && !(sd && sd.hidden));
        }
        function getJobLogEl() {
          return document.getElementById("job-live-log") || document.getElementById("note-job-log");
        }
        function hasActiveJobLog() {
          if (!getJobLogEl()) return false;
          var es = window.__autocrankJobES;
          return !!(es && es.readyState !== 2);
        }
        function isLibTreeEditing() {
          return typeof window.__autocrankIsLibTreeEditing === "function" && window.__autocrankIsLibTreeEditing();
        }
        function isTypingInput(el) {
          if (!el) return false;
          var tag = el.tagName;
          return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || !!el.isContentEditable;
        }
        function checkWorkspaceVersion() {
          if (document.visibilityState === "hidden") return;
          var openDialogNow = document.querySelector("dialog[open]");
          if (window.__autocrankPendingReload && !openDialogNow && !isSwarmLogOpen() && !getJobLogEl() && !isLibTreeEditing()) {
            var typingNow = isTypingInput(document.activeElement);
            var openPopNow = document.querySelector("details.pop-wrap[open]");
            if (!window.AUTOCRANK_DIRTY && !typingNow && !openPopNow) {
              window.__autocrankPendingReload = false;
              if (typeof window.autocrankSoftRefreshLibrary === "function" && window.autocrankSoftRefreshLibrary()) {
                return;
              }
              if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
              reloadPreservingScroll();
              return;
            }
          }
          fetch("/api/version", { cache: "no-store" })
            .then(function (r) { return r.ok ? r.text() : null; })
            .then(function (fp) {
              if (!fp) return;
              if (lastFp === null) { lastFp = fp; return; }
              if (fp !== lastFp) {
                lastFp = fp;
                var typing = isTypingInput(document.activeElement);
                var openPop = document.querySelector("details.pop-wrap[open]");
                var openDialog = document.querySelector("dialog[open]");
                if (hasActiveJobLog()) {
                  return;
                } else if (getJobLogEl()) {
                  var jb = document.getElementById("sync-banner");
                  if (jb) jb.classList.add("visible");
                  else window.__autocrankPendingReload = true;
                } else if (openDialog || isSwarmLogOpen() || isLibTreeEditing()) {
                  window.__autocrankPendingReload = true;
                } else if (window.AUTOCRANK_DIRTY || typing || openPop) {
                  var b = document.getElementById("sync-banner");
                  if (b) b.classList.add("visible");
                  else window.__autocrankPendingReload = true;
                } else {
                  if (typeof window.autocrankSoftRefreshLibrary === "function" && window.autocrankSoftRefreshLibrary()) {
                    return;
                  }
                  if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
                  reloadPreservingScroll();
                }
              }
            })
            .catch(function () {});
        }
        window.autocrankEnsureLiveSync = function () {
          if (!pollTimer) {
            checkWorkspaceVersion();
            pollTimer = setInterval(checkWorkspaceVersion, 2000);
          }
        };
        window.autocrankEnsureLiveSync();
        document.addEventListener("visibilitychange", function () {
          if (document.visibilityState === "visible") checkWorkspaceVersion();
        });
      }"#
        },
        swarm_poll_script = if mode.is_read_only() {
            ""
        } else {
            r#"if (typeof fetch === "function" && location.protocol !== "file:" && !document.getElementById("cb-swarm-drawer")) {
        var stripSwarmTimer = null;
        var swarmPollGen = 0;
        function pollGlobalSwarm() {
          var gen = ++swarmPollGen;
          if (stripSwarmTimer) {
            clearTimeout(stripSwarmTimer);
            stripSwarmTimer = null;
          }
          if (document.visibilityState === "hidden") {
            stripSwarmTimer = setTimeout(function () { if (gen === swarmPollGen) pollGlobalSwarm(); }, 6000);
            return;
          }
          fetch("/api/swarm/status", { cache: "no-store" })
            .then(function (r) { return r.ok ? r.json() : null; })
            .then(function (data) {
              if (gen !== swarmPollGen) return;
              var run = data && data.run ? data.run : null;
              window.autocrankSyncSwarmIndicator(run);
              stripSwarmTimer = setTimeout(function () { if (gen === swarmPollGen) pollGlobalSwarm(); }, (run && run.active) ? 3000 : 10000);
            })
            .catch(function () {
              if (gen !== swarmPollGen) return;
              stripSwarmTimer = setTimeout(function () { if (gen === swarmPollGen) pollGlobalSwarm(); }, 10000);
            });
        }
        pollGlobalSwarm();
        document.addEventListener("visibilitychange", function () {
          if (document.visibilityState === "visible") {
            pollGlobalSwarm();
          }
        });
      }"#
        },
        csrf_json = crate::web::state::json_for_script(&csrf_token),
        swarm_strip = if mode.is_read_only() {
            String::new()
        } else {
            let pan_svg = render_cooking_pan_svg("swarm-strip-icon", "cook-pan-clip-strip");
            format!(
                r##"<div id="swarm-strip" class="swarm-strip" role="status" aria-live="polite" hidden><div class="swarm-strip-left">{pan_svg}<span id="swarm-strip-title" class="swarm-strip-title"></span><span id="swarm-strip-meta" class="swarm-strip-meta tabular"></span></div><div class="swarm-strip-actions"><a id="swarm-strip-open" class="btn swarm-strip-btn" href="/t/{slug_esc}/graph" hidden>Open board</a><button type="button" id="swarm-strip-logs" class="btn swarm-strip-btn" aria-expanded="false" hidden>Open logs</button><button type="button" id="swarm-strip-cancel" class="btn-danger swarm-strip-btn" hidden>Cancel</button><button type="button" id="swarm-strip-refresh" class="btn swarm-strip-btn" hidden>Refresh board</button><button type="button" id="swarm-strip-dismiss" class="btn swarm-strip-btn" hidden>Dismiss</button></div></div>"##,
                pan_svg = pan_svg,
                slug_esc = slug_esc,
            )
        },
        sync_banner = if mode.is_static_export() || active_tab == "sync" || active_tab == "settings"
        {
            ""
        } else {
            r#"<div id="sync-banner" class="sync-banner">
      <span>Workspace changed on disk while editing.</span>
      <button type="button" onclick="reloadPreservingScroll()">Reload</button>
    </div>"#
        },
        mode_label = match mode {
            AccessMode::StaticExport { .. } => "static bundle",
            AccessMode::ReadOnly => "read-only",
            AccessMode::LocalEdit => "local",
        },
        ro_strip = ro_strip,
        body_inner = body_inner,
        unlink_dialog = if mode.is_read_only() {
            ""
        } else {
            r#"<dialog id="unlink-dialog" class="confirm-dialog" aria-labelledby="unlink-dialog-title">
    <h2 id="unlink-dialog-title">Unlink item?</h2>
    <p id="unlink-dialog-body"></p>
    <div class="confirm-dialog-actions">
      <button type="button" id="unlink-cancel">Cancel</button>
      <button type="button" id="unlink-confirm" class="btn-danger">Remove</button>
    </div>
  </dialog>"#
        },
    )
}

/// Shared left rail: filterable claims list + notes/scratch list, always visible in 16:9 Workbench.
#[expect(
    clippy::too_many_arguments,
    reason = "left-rail SSR renderer; consolidate into view context struct later"
)]
#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; split incrementally"
)]
pub(super) fn render_left_rail(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    active_claim: Option<&str>,
    active_note: Option<&str>,
    filter: &str,
    show_inactive: bool,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let eval = &ws_eval.threads[&td.slug];
    let slug = escape_html(&td.slug);
    let inact_q = if show_inactive { "&inactive=1" } else { "" };
    let frontier_items = compute_next_frontier(ws, ws_eval, Some(&td.slug));

    let ordered_ids: Vec<(String, Option<usize>)> = if filter == "frontier" {
        frontier_items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let doc = td.claims.get(&item.card)?;
                if doc.frontmatter.kind == CardKind::DeadEnd
                    || (!show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active)
                {
                    return None;
                }
                Some((item.card.clone(), Some(idx + 1)))
            })
            .collect()
    } else {
        td.claims
            .iter()
            .filter_map(|(id, doc)| {
                if doc.frontmatter.kind == CardKind::DeadEnd
                    || (!show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active)
                {
                    return None;
                }
                let st = &eval.states[id];
                let keep = match filter {
                    "attention" => matches!(
                        st.state,
                        EpistemicState::Untested
                            | EpistemicState::NeedsReferee
                            | EpistemicState::RefereeGap
                            | EpistemicState::RefereeAbstain
                            | EpistemicState::Stale
                            | EpistemicState::Falsified
                    ),
                    "verified" => st.is_clean_green,
                    "signoff" | "stale" => {
                        st.direct_human_signoff_count() > 0
                            || st.has_direct_suspect_taint()
                            || st.state == EpistemicState::RefereeAbstain
                    }
                    _ => true,
                };
                keep.then(|| (id.clone(), None))
            })
            .collect()
    };

    let dead_ids: Vec<&String> = td
        .claims
        .iter()
        .filter_map(|(id, doc)| {
            if doc.frontmatter.kind != CardKind::DeadEnd {
                return None;
            }
            if !show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active {
                return None;
            }
            Some(id)
        })
        .collect();

    // Precompute frontier rank and effective priority maps so All view matches Frontier steering
    let frontier_rank_map: BTreeMap<String, usize> = frontier_items
        .iter()
        .enumerate()
        .map(|(i, item)| (item.card.clone(), i + 1))
        .collect();
    let frontier_prio_map: BTreeMap<String, CardPriority> = frontier_items
        .iter()
        .map(|item| (item.card.clone(), item.priority))
        .collect();

    let mut claim_items = String::new();
    for (id, explicit_rank) in &ordered_ids {
        let Some(doc) = td.claims.get(id) else {
            continue;
        };
        let st = &eval.states[id];
        let is_act = active_claim == Some(id.as_str());
        let act_cls = if is_act { " active" } else { "" };
        let claim_href = if mode.is_static_export() {
            format!("/t/{slug}/c/{cid}", cid = escape_html(id))
        } else {
            format!(
                "/t/{slug}/c/{cid}?filter={f}{inact_q}",
                cid = escape_html(id),
                f = escape_html(filter)
            )
        };
        let frontier_rank = explicit_rank.or_else(|| frontier_rank_map.get(id).copied());
        let rank_tag = frontier_rank
            .map(|r| format!(r#"<span class="rail-frontier-rank">#{r}</span>"#))
            .unwrap_or_default();
        let kind_lbl = card_kind_code(doc.frontmatter.kind);
        let eff_prio = frontier_prio_map
            .get(id)
            .copied()
            .unwrap_or(doc.frontmatter.priority);
        let prio_tag =
            render_priority_badge(doc.frontmatter.priority, eff_prio, "Low frontier priority");
        let lock_tag = if st.statement_lock_broken {
            r#"<span class="c-lock is-err" title="Statement lock broken" aria-label="Statement lock broken">&#x1F513;</span>"#
        } else if st.statement_locked {
            r#"<span class="c-lock" title="Statement locked" aria-label="Statement locked">&#x1F512;</span>"#
        } else {
            ""
        };
        let glyph = crate::graph::card_status_glyph(st);
        let blocker_ct = crate::graph::card_blockers(st, td.evidence.get(id)).len();
        let direct_uses = crate::graph::count_direct_card_uses(ws, &td.slug, id);
        let (foot_left, foot_right, foot_left_err, foot_right_tone) =
            crate::graph::card_slot_telemetry(
                td,
                doc,
                st,
                td.evidence.get(id),
                direct_uses,
                blocker_ct,
            );
        let status_html = render_status_chip(glyph.tone, glyph.quiet_code, glyph.human_verified);
        let card_key_esc = escape_html(&format!("{}/{id}", td.slug));
        let fl_cls = if foot_left_err { "t-err" } else { "t-sub" };
        let fl_err_flag = if foot_left_err { "1" } else { "0" };

        claim_items.push_str(&format!(
            r#"<a href="{claim_href}" class="scard ws-card st-{st_tone}{act_cls}" data-card-key="{card_key_esc}" data-static-tone="st-{st_tone}" data-foot-left="{fl_esc}" data-foot-left-err="{fl_err_flag}" data-foot-right="{fr_esc}" data-foot-right-tone="{fr_tone}" title="{title_esc} — {state_lbl}">
  <div class="top-sweep" aria-hidden="true"></div>
  <div class="slot-top">
    <span class="slot-top-left"><span class="c-kind">{kind_lbl}</span>{rank_tag}{prio_tag}{lock_tag}</span>
    <span class="slot-status-wrap">{status_html}</span>
  </div>
  <div class="slot-title-2">{title_esc}</div>
  <div class="slot-foot">
    <span class="slot-foot-left mono {fl_cls}">{fl_esc}</span>
    <span class="slot-foot-right mono {fr_tone}">{fr_esc}</span>
  </div>
</a>"#,
            st_tone = glyph.tone,
            fl_esc = escape_html(&foot_left),
            fr_esc = escape_html(&foot_right),
            fr_tone = foot_right_tone,
            title_esc = escape_html(&doc.frontmatter.title),
            state_lbl = escape_html(&st.label),
        ));
    }
    if claim_items.is_empty() {
        claim_items.push_str(
            r#"<div class="small muted" style="padding:6px 4px">No matching cards.</div>"#,
        );
    }

    let new_claim_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/cards/new" class="quick-add" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <select name="kind" class="kind-sel" aria-label="Card kind" title="Card kind">
    <option value="claim">claim</option>
    <option value="definition">def</option>
    <option value="example">ex</option>
    <option value="dead_end">dead</option>
  </select>
  <input type="text" name="title" placeholder="New card title..." required />
  <button type="submit">+</button>
</form>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let dead_section_html = if dead_ids.is_empty() {
        String::new()
    } else {
        let active_is_dead =
            active_claim.is_some_and(|ac| dead_ids.iter().any(|id| id.as_str() == ac));
        let open_attr = if active_is_dead { " open" } else { "" };
        let mut dead_items = String::new();
        for id in &dead_ids {
            let Some(doc) = td.claims.get(*id) else {
                continue;
            };
            let st = &eval.states[*id];
            let is_act = active_claim == Some(id.as_str());
            let act_cls = if is_act { " active" } else { "" };
            let dead_href = if mode.is_static_export() {
                format!("/t/{slug}/c/{cid}", cid = escape_html(id))
            } else {
                format!(
                    "/t/{slug}/c/{cid}?filter={f}{inact_q}",
                    cid = escape_html(id),
                    f = escape_html(filter)
                )
            };
            let card_key_esc = escape_html(&format!("{}/{id}", td.slug));
            let glyph = crate::graph::card_status_glyph(st);
            let cx_chip = if !glyph.quiet_code.is_empty() {
                format!(
                    r#"<span class="mono t-mute dead-cx-tag">{}</span>"#,
                    escape_html(glyph.quiet_code)
                )
            } else {
                String::new()
            };
            let rel_hint = if !doc.frontmatter.targets.is_empty() {
                let first = &doc.frontmatter.targets[0];
                if doc.frontmatter.targets.len() > 1 {
                    format!("× {first} +{}", doc.frontmatter.targets.len() - 1)
                } else {
                    format!("× {first}")
                }
            } else if !doc.frontmatter.deps.is_empty() {
                let first = &doc.frontmatter.deps[0];
                if doc.frontmatter.deps.len() > 1 {
                    format!("↘ {first} +{}", doc.frontmatter.deps.len() - 1)
                } else {
                    format!("↘ {first}")
                }
            } else {
                "thread-wide".to_string()
            };
            dead_items.push_str(&format!(
                r#"<a href="{dead_href}" class="scard scard-dead st-mute{act_cls}" data-card-key="{card_key_esc}" data-static-tone="st-mute" title="{title_esc} — {state_lbl}">
  <div class="slot-top">
    <span class="slot-top-left"><span class="c-kind is-dead">DEAD</span>{cx_chip}</span>
    <span class="mono t-sub dead-rel-hint">{rel_esc}</span>
  </div>
  <div class="slot-title-2">{title_esc}</div>
</a>"#,
                rel_esc = escape_html(&rel_hint),
                title_esc = escape_html(&doc.frontmatter.title),
                state_lbl = escape_html(&st.label),
            ));
        }
        format!(
            r#"<div class="rail-section wb-dead-section">
    <details class="wb-dead-details"{open_attr}>
      <summary class="rail-head wb-dead-summary">
        <span>Dead ends ({n})</span>
        <span class="wb-dead-chev" aria-hidden="true">&#x25B8;</span>
      </summary>
      <div class="rail-list wb-dead-list">{dead_items}</div>
    </details>
  </div>"#,
            n = dead_ids.len(),
        )
    };

    let mut note_items = String::new();
    for n in &td.notes {
        let is_act = active_note == Some(n.slug.as_str());
        let act_cls = if is_act { " active" } else { "" };
        note_items.push_str(&format!(
            r#"<a href="/t/{slug}/notes?file={fq}" class="rail-item{act_cls}">
  <div class="rail-item-title">{f}</div>
</a>"#,
            fq = crate::web::state::percent_encode_query(&n.slug),
            f = escape_html(&n.slug),
        ));
    }
    if note_items.is_empty() {
        note_items.push_str(r#"<div class="small muted" style="padding:4px">No notes yet.</div>"#);
    }

    let new_note_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/notes/new" class="quick-add" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="text" name="name" placeholder="New note (.md, .tex, or .typ)..." required />
  <button type="submit">+</button>
</form>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let toggle_inact = if show_inactive { "" } else { "&inactive=1" };
    let inact_txt = if show_inactive {
        "Hide archived"
    } else {
        "Show archived"
    };

    let rail_head_right = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<a class="small muted" href="/t/{slug}?filter={f_cur}{toggle_inact}">{inact_txt}</a>"#,
            f_cur = escape_html(filter)
        )
    };
    let rail_filters = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<div class="rail-filters">
      <a href="/t/{slug}?filter=all{inact_q}" class="{f_all}">All</a>
      <a href="/t/{slug}?filter=frontier{inact_q}" class="{f_fr}" title="Unblocked next-step frontier ({fr_n})">Frontier</a>
      <a href="/t/{slug}?filter=attention{inact_q}" class="{f_att}">Todo</a>
      <a href="/t/{slug}?filter=verified{inact_q}" class="{f_ver}">Clean</a>
      <a href="/t/{slug}?filter=signoff{inact_q}" class="{f_sgn}" title="Direct root cards needing human source sign-off or suspect review">Sign-off</a>
    </div>"#,
            f_all = if filter == "all" { "active" } else { "" },
            f_fr = if filter == "frontier" { "active" } else { "" },
            fr_n = frontier_items.len(),
            f_att = if filter == "attention" { "active" } else { "" },
            f_ver = if filter == "verified" { "active" } else { "" },
            f_sgn = if filter == "signoff" || filter == "stale" {
                "active"
            } else {
                ""
            },
        )
    };

    let live_rail_script = if mode.is_read_only() {
        String::new()
    } else {
        r#"<script>
(function () {
  var cards = Array.from(document.querySelectorAll('.left-rail a.scard[data-card-key]'));
  if (!cards.length || typeof fetch !== 'function') return;
  var origStatus = Object.create(null);
  cards.forEach(function (el) {
    var sw = el.querySelector('.slot-status-wrap');
    origStatus[el.getAttribute('data-card-key')] = sw ? sw.innerHTML : '';
  });
  var activeDetails = Object.create(null);
  function fmtElapsed(ms) {
    var s = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    return s < 60 ? (s + 's') : (Math.floor(s / 60) + 'm ' + (s % 60) + 's');
  }
  function ensureRailLiveChip(sw, code) {
    if (!sw) return;
    var stage = String(code || 'REF');
    if (sw.getAttribute('data-live-stage') === stage && sw.querySelector('.cb-ref-light')) {
      return;
    }
    var existingStage = sw.querySelector('.cb-ref-light .live-stage');
    if (existingStage) {
      existingStage.textContent = stage;
      sw.setAttribute('data-live-stage', stage);
      return;
    }
    sw.innerHTML = '<span class="st-chip t-live cb-ref-light is-on"><svg class="spin-arc" viewBox="0 0 16 16" fill="none" aria-hidden="true"><circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-opacity="0.22" stroke-width="2"/><path d="M13.5 8A5.5 5.5 0 0 0 8 2.5" stroke="var(--live)" stroke-width="2" stroke-linecap="round"/></svg><span class="live-stage"></span></span>';
    var lbl = sw.querySelector('.live-stage');
    if (lbl) lbl.textContent = stage;
    sw.setAttribute('data-live-stage', stage);
  }
  function paintLive() {
    cards.forEach(function (el) {
      var ck = el.getAttribute('data-card-key');
      var info = activeDetails[ck];
      var sw = el.querySelector('.slot-status-wrap');
      var fl = el.querySelector('.slot-foot-left');
      var fr = el.querySelector('.slot-foot-right');
      var stTone = el.getAttribute('data-static-tone') || 'st-mute';
      if (info) {
        el.classList.remove('st-ok', 'st-warn', 'st-err', 'st-mute');
        el.classList.add('st-live', 'is-ref-running');
        ensureRailLiveChip(sw, info.stage_code || 'REF');
        if (fl) {
          fl.textContent = info.label || 'referee';
          fl.title = info.full_label || info.label || '';
          fl.className = 'slot-foot-left mono t-sub';
        }
        if (fr) {
          fr.textContent = info.started_ms ? fmtElapsed(info.started_ms) : 'live';
          fr.className = 'slot-foot-right mono t-live';
        }
      } else if (el.classList.contains('st-live') || (sw && sw.hasAttribute('data-live-stage'))) {
        el.classList.remove('st-live', 'is-ref-running');
        el.classList.add(stTone);
        if (sw) {
          sw.removeAttribute('data-live-stage');
          sw.innerHTML = origStatus[ck] || '';
        }
        if (fl) {
          fl.textContent = el.getAttribute('data-foot-left') || '';
          fl.className = 'slot-foot-left mono ' + (el.getAttribute('data-foot-left-err') === '1' ? 't-err' : 't-sub');
          fl.removeAttribute('title');
        }
        if (fr) {
          fr.textContent = el.getAttribute('data-foot-right') || '';
          fr.className = 'slot-foot-right mono ' + (el.getAttribute('data-foot-right-tone') || 't-sub');
        }
      }
    });
  }
  function tickRailElapsed() {
    if (!Object.keys(activeDetails).length) return;
    cards.forEach(function (el) {
      var info = activeDetails[el.getAttribute('data-card-key')];
      if (!info || !info.started_ms) return;
      var fr = el.querySelector('.slot-foot-right');
      if (fr) fr.textContent = fmtElapsed(info.started_ms);
    });
  }
  function poll() {
    if (document.hidden) return;
    fetch('/api/referee-status', { cache: 'no-store' })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (j) {
        if (!j) return;
        activeDetails = Object.create(null);
        var det = j.details || {};
        var run = j.running || {};
        Object.keys(run).forEach(function (k) {
          activeDetails[k] = det[k] || { job_id: run[k], stage_code: 'REF', label: 'referee', started_ms: Date.now() };
        });
        paintLive();
      })
      .catch(function () {});
  }
  poll();
  setInterval(poll, 3500);
  setInterval(tickRailElapsed, 1000);
})();
</script>"#.to_string()
    };

    format!(
        r#"<aside class="left-rail">
  <div class="rail-section">
    <div class="rail-head">
      <span>Cards ({card_cnt})</span>
      {rail_head_right}
    </div>
    {rail_filters}
    <div class="rail-list">{claim_items}</div>
    {new_claim_form}
  </div>
  {dead_section_html}
  <div class="rail-section" style="border-bottom:0">
    <div class="rail-head"><span>Notes &amp; scratch</span></div>
    <div class="rail-list">{note_items}</div>
    {new_note_form}
  </div>
  <script>(function(){{var a=document.querySelector('.left-rail a.scard.active');if(a&&a.scrollIntoView)try{{a.scrollIntoView({{block:'nearest'}});}}catch(_){{}}}})();</script>
  {live_rail_script}
</aside>"#,
        card_cnt = ordered_ids.len(),
    )
}
