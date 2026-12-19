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

  window.Autocrank.syncCookingPans = function () {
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
