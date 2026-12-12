// Copyright (c) 2026 ushetazhr — MIT License (see LICENSE).
// Tinkercad Circuits bridge — installed into the page as `window.__tkBridge`.
//
// The Rust side evaluates this file (idempotent) and calls individual
// functions. Read operations derive screen coordinates from the current render
// transform; write operations validate the target and verify the changed model.
(() => {
  if (window.__tkBridge && window.__tkBridge.v === 19) return 'ready';

  const VERSION = 19;

  const all = (sel) => Array.from(document.querySelectorAll(sel));
  const one = (sel) => document.querySelector(sel);
  const txt = (el) => ((el && (el.innerText || el.textContent)) || '').trim();
  const attr = (el, names) => {
    if (!el || !el.getAttribute) return null;
    for (const name of names) {
      const value = el.getAttribute(name);
      if (value) return value;
    }
    return null;
  };
  const visible = (el) => {
    if (!el) return false;
    const rect = el.getBoundingClientRect();
    if (rect.width < 2 || rect.height < 2) return false;
    const style = getComputedStyle(el);
    return style.display !== 'none' && style.visibility !== 'hidden' && style.opacity !== '0';
  };

  // Chrome stops requestAnimationFrame for occluded or backgrounded windows, so
  // waiting on frames alone leaves a spawned model half-placed until the CDP call
  // times out. Resolve on whichever comes first: a frame or a short timer.
  const nextFrame = (timeoutMs = 150) => new Promise((resolve) => {
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      resolve();
    };
    try {
      requestAnimationFrame(finish);
    } catch (_) {}
    setTimeout(finish, timeoutMs);
  });

  function detectMode() {
    const path = location.pathname || '';
    if (/\/circuits\/(design|editor)/.test(path) || /^Circuit design\b/i.test(document.title || '') || !!window.circuit_editor) return 'circuits';
    if (/\/things\/design/.test(path) || /\/3d\//.test(path)) return '3d';
    if (/codeblocks/.test(path)) return 'codeblocks';
    if (/\/dashboard/.test(path) || path === '/' || path === '') return 'dashboard';
    if (/tinkercad\.com/.test(location.hostname)) return 'other-tinkercad';
    return 'not-tinkercad';
  }

  // The circuit editor surface is the largest canvas/svg in the viewport.
  function mainSurface() {
    const candidates = [];
    for (const el of all('canvas, svg')) {
      const rect = el.getBoundingClientRect();
      if (rect.width < 200 || rect.height < 150) continue;
      if (!visible(el) || el.closest('.circuits_annotation')) continue;
      const stage = el.matches('svg.hasSVG') || el.parentElement && el.parentElement.classList.contains('hasSVG');
      candidates.push({ el, kind: el.tagName.toLowerCase(), area: rect.width * rect.height, stage: stage ? 1 : 0 });
    }
    candidates.sort((a, b) => b.stage - a.stage || b.area - a.area);
    return candidates[0] || null;
  }

  function occludingOverlays(surfaceEl) {
    const selectors = [
      '.editor__sidebar',
      '.code_panel',
      '.editor__component_picker',
      '[class*="editor__toolbar" i]',
      '[class*="inspector" i]',
      '[role="dialog"]',
    ];
    const out = [];
    const seen = new Set();
    for (const el of all(selectors.join(','))) {
      if (seen.has(el) || !visible(el)) continue;
      seen.add(el);
      if (surfaceEl && (el === surfaceEl || el.contains(surfaceEl) || surfaceEl.contains(el))) continue;
      const r = el.getBoundingClientRect();
      if (r.width < 10 || r.height < 10) continue;
      if (r.right <= 0 || r.bottom <= 0 || r.left >= window.innerWidth || r.top >= window.innerHeight) continue;
      out.push({ x: r.left, y: r.top, width: r.width, height: r.height });
    }
    return out;
  }

  function isPointOccluded(x, y, surfaceEl) {
    const hit = document.elementFromPoint(x, y);
    if (!hit) return null;
    if (surfaceEl && (hit === surfaceEl || surfaceEl.contains(hit))) return null;
    if (hit.closest && hit.closest('svg.hasSVG, .hasSVG')) return null;
    const ui = hit.closest && hit.closest('.editor__sidebar, .code_panel, .editor__component_picker, [class*="editor__toolbar" i], [class*="inspector" i], [role="dialog"]');
    if (ui) {
      const cls = String((hit.className && hit.className.baseVal) || hit.className || '').trim();
      return `${hit.tagName.toLowerCase()}${cls ? '.' + cls.split(/\s+/)[0] : ''}`;
    }
    // A loading veil is only real occlusion while the editor runtime is absent.
    // Chrome suspends animations in occluded windows, so a finished load can
    // leave the veil at opacity 1 forever; settleLoadingOverlay() clears it.
    if (hit.closest && hit.closest('.loading') && !runtimeReady()) {
      return 'div.loading';
    }
    return null;
  }

  function runtimeReady() {
    const runtime = window.circuit_editor;
    return !!(runtime && runtime.root && runtime.root.circuit && runtime.data);
  }

  // Tinkercad fades `.loading` out with a Velocity animation. In an occluded tab
  // Chrome pauses the animation queue, so the veil stays opaque and every
  // elementFromPoint hit lands on it. Once the circuit runtime is alive the veil
  // is decoration; finish or hide it so input can reach the canvas.
  function settleLoadingOverlay() {
    if (!runtimeReady()) return false;
    let settled = false;
    for (const el of all('.loading')) {
      if (!visible(el)) continue;
      try {
        const $ = window.jQuery;
        if ($ && $.fn && typeof $.fn.velocity === 'function') { $(el).velocity('finish'); settled = true; }
      } catch (_) {}
      if (visible(el)) {
        try { el.style.opacity = '0'; el.style.pointerEvents = 'none'; el.style.visibility = 'hidden'; } catch (_) {}
        settled = true;
      }
    }
    return settled;
  }

  function surfaceInfo() {
    const surface = mainSurface();
    if (!surface) return null;
    const rect = surface.el.getBoundingClientRect();
    return {
      kind: surface.kind,
      id: surface.el.id || null,
      className: (surface.el.className && surface.el.className.baseVal) || surface.el.className || null,
      rect: {
        x: Math.round(rect.x * 100) / 100,
        y: Math.round(rect.y * 100) / 100,
        width: Math.round(rect.width * 100) / 100,
        height: Math.round(rect.height * 100) / 100,
      },
      canvasBacking:
        surface.kind === 'canvas'
          ? { width: surface.el.width, height: surface.el.height }
          : null,
    };
  }

  function simulationControls() {
    const out = [];
    for (const el of all('button, [role="button"], [aria-label], [title]')) {
      const label = [txt(el), attr(el, ['aria-label', 'title', 'data-testid']) || '']
        .join(' ')
        .trim();
      if (!label) continue;
      if (!/simulat|start|stop|pause|run/i.test(label)) continue;
      if (!visible(el)) continue;
      out.push({
        label: label.slice(0, 120),
        ariaPressed: attr(el, ['aria-pressed']),
        disabled: !!el.disabled,
      });
      if (out.length >= 12) break;
    }
    return out;
  }

  function errorTexts() {
    const out = [];
    const selectors = [
      '[role="alert"]',
      '[class*="error" i]',
      '[class*="alert" i]',
      '[data-testid*="error" i]',
    ];
    const seen = new Set();
    for (const sel of selectors) {
      for (const el of all(sel)) {
        if (!visible(el)) continue;
        const text = txt(el);
        if (!text || text.length > 400) continue;
        if (seen.has(text)) continue;
        seen.add(text);
        out.push(text);
        if (out.length >= 8) return out;
      }
    }
    return out;
  }

  function screenBoundsForGroup(group) {
    if (!group) return null;
    const graphic = group.matches && group.matches('svg[class*="cgfx__"]')
      ? group
      : group.querySelector && group.querySelector('svg[class*="cgfx__"]');
    if (graphic && graphic.getBBox && graphic.getScreenCTM && window.DOMPoint) {
      try {
        const b = graphic.getBBox();
        const m = graphic.getScreenCTM();
        const points = [
          new DOMPoint(b.x, b.y).matrixTransform(m),
          new DOMPoint(b.x + b.width, b.y).matrixTransform(m),
          new DOMPoint(b.x, b.y + b.height).matrixTransform(m),
          new DOMPoint(b.x + b.width, b.y + b.height).matrixTransform(m),
        ];
        const xs = points.map((p) => p.x), ys = points.map((p) => p.y);
        return { x: Math.min(...xs), y: Math.min(...ys), width: Math.max(...xs) - Math.min(...xs), height: Math.max(...ys) - Math.min(...ys) };
      } catch (_) {}
    }
    try { return group.getBoundingClientRect(); } catch (_) { return null; }
  }

  function circuitReadNetlist() {
    const runtime = window.circuit_editor;
    if (!runtime || !runtime.root || !runtime.root.circuit) {
      return JSON.stringify({ error: 'circuit runtime unavailable', components: [], wires: [] });
    }
    const circuit = runtime.root.circuit;
    const data = runtime.data || {};
    const surface = mainSurface();
    const canvasRect = surface ? surface.el.getBoundingClientRect() : null;
    const rectJson = (r) => r ? { x: +r.x.toFixed(2), y: +r.y.toFixed(2), width: +r.width.toFixed(2), height: +r.height.toFixed(2) } : null;
    const values = (collection) => {
      if (!collection) return [];
      if (typeof collection.values === 'function') { try { return Array.from(collection.values()).filter((v) => v != null); } catch (_) {} }
      if (typeof collection.forEach === 'function') { const out = []; try { collection.forEach((v) => { if (v != null) out.push(v); }); } catch (_) {} return out; }
      if (typeof collection.getData === 'function') {
        try { const d = collection.getData(); return Object.values((d && d.content) || {}); } catch (_) {}
      }
      return Array.isArray(collection) ? collection : [];
    };
    const collection = (name) => data[name] || circuit[name] || null;
    const entries = (source) => {
      if (!source) return [];
      try {
        if (typeof source.keys === 'function' && typeof source.values === 'function') {
          const keys = Array.from(source.keys());
          const items = Array.from(source.values());
          return keys.map((key, index) => [String(key), items[index]]).filter((entry) => entry[1] != null);
        }
      } catch (_) {}
      return values(source).map((value, index) => [String(index), value]);
    };
    const deviceEntries = entries(collection('devices'));
    const deviceById = new Map();
    const components = deviceEntries.map(([key, device], index) => {
      let modelData = device;
      try { if (device.getData) modelData = device.getData() || device; } catch (_) {}
      let description = {};
      try { description = device.getDescription ? (device.getDescription() || {}) : modelData.getDescription ? (modelData.getDescription() || {}) : {}; } catch (_) {}
      const id = String(key || modelData.id || modelData.uuid || device.id || `device-${index}`);
      deviceById.set(id, device);
      const type = String(description.device && description.device.name || description.footprint_name || description.name || description.type || modelData.deviceName || modelData.name || 'unknown');
      const editor = runtime.circuitEditor || {};
      const breadboardEditor = editor.breadboardEditor || editor.breadboardGui && editor.breadboardGui.circuitEditor || null;
      const deviceView = entries(modelData.breadboard && modelData.breadboard.views || device.breadboard && device.breadboard.views || device.views).map((entry) => entry[1]).find((view) => view && view.group && view.group.getBoundingClientRect) || null;
      const deviceElement = deviceView && deviceView.group;
      const deviceRect = rectJson(screenBoundsForGroup(deviceElement));
      let rotation = Number(modelData.rotation || modelData.angle || 0);
      try { const transform = deviceElement && deviceElement.getAttribute('transform') || ''; const part = transform.split('rotate(')[1]; if (part) rotation = Number(part.split(')')[0]); } catch (_) {}
      const terminalEntries = entries(modelData.terminals || device.terminals || description.terminals || []);
      const terminalById = new Map();
      const pins = terminalEntries.map(([terminalKey, pin], pi) => {
        terminalById.set(terminalKey, pin);
        const terminalData = pin && pin.getData ? pin.getData() : pin;
        let terminalDescription = {};
        try { terminalDescription = pin && pin.getBreadboardDescription ? (pin.getBreadboardDescription() || {}) : {}; } catch (_) {}
        const nameValue = (() => { try { return device.getTerminalName ? device.getTerminalName(terminalKey) : null; } catch (_) { return null; } })();
        const name = String(nameValue || terminalDescription.name || terminalData && terminalData.name || terminalKey || `pin-${pi}`);
        const terminalView = entries(pin && pin.views).map((entry) => entry[1]).find((view) => view && view.group && view.group.getBoundingClientRect) || null;
        const pinElement = terminalView && terminalView.group;
        let point = null;
        if (pinElement) { const pr = screenBoundsForGroup(pinElement); if (pr) point = { x: +((pr.x + pr.width / 2)).toFixed(2), y: +((pr.y + pr.height / 2)).toFixed(2) }; }
        else if (pin && pin.getBreadboardPos && deviceElement) {
          try {
            const p = pin.getBreadboardPos();
            const graphic = deviceElement.querySelector && deviceElement.querySelector('svg[class*=\"cgfx__\"]');
            const ctm = graphic && graphic.getScreenCTM && graphic.getScreenCTM();
            if (p && ctm && window.DOMPoint) { const q = new DOMPoint(Number(p.x), Number(p.y)).matrixTransform(ctm); point = { x: +q.x.toFixed(2), y: +q.y.toFixed(2) }; }
          } catch (_) {}
        }
        let net = null;
        try { const n = pin && pin.getNet ? pin.getNet() : pin && pin.net; net = n && String(n.id || n.name || n); if (net === '') net = null; } catch (_) {}
        return { id: terminalKey == null ? null : String(terminalKey), name, x: point && point.x, y: point && point.y, net };
      });
      const properties = {};
      const propertyDetails = {};
      try {
        const rawProperties = modelData.properties || {};
        const propertyEntries = typeof rawProperties.values === 'function'
          ? entries(rawProperties)
          : Object.entries(rawProperties);
        for (const [propertyKey, propertyRecord] of propertyEntries) {
          if (!propertyRecord) continue;
          let property = propertyRecord;
          try { if (propertyRecord.getData) property = propertyRecord.getData() || propertyRecord; } catch (_) {}
          const propertyName = String(property.name || property.id || propertyKey || '');
          if (propertyName) {
            properties[propertyName] = property.value == null ? null : property.value;
            propertyDetails[propertyName] = { id: property.id == null ? propertyKey : property.id, name: propertyName, unit: property.unit || null, prefix: property.prefix || null, value: property.value == null ? null : property.value };
          }
        }
      } catch (_) {}
      const resistance = Object.entries(properties).find(([name]) => /resist/i.test(name));
      const value = modelData.value == null ? resistance ? resistance[1] : null : modelData.value;
      let origin = null;
      if (deviceElement) { try { const transform = String(deviceElement.getAttribute('transform') || ''); const part = transform.split('translate(')[1]; if (part) { const pair = part.split(')')[0].split(/[ ,]+/).map(Number); if (pair.length >= 2 && pair.every(Number.isFinite)) origin = { x: pair[0], y: pair[1] }; } } catch (_) {} }
      return {
        id, type, value, properties, property_details: propertyDetails,
        rotation, origin, bounding_box: deviceRect, pins,
      };
    });
    const wires = values(collection('wires')).map((wire) => {
      const endpointName = (part) => {
        if (!part) return null;
        let data = part;
        try { if (typeof part.getData === 'function') data = part.getData() || part; } catch (_) {}
        // Tinkercad's wire terminals expose a composite pin id. Match it back
        // to the netlist's rendered terminal list instead of treating a
        // versioned getter (wire.begin / wire.end) like a plain field.
        const fields = ['pmid', 'sdid', 'spid', 'ppid', 'sppid', 'bbid'];
        const composite = fields.every((field) => Object.prototype.hasOwnProperty.call(data, field))
          ? fields.map((field) => data[field] == null ? 'null' : String(data[field])).join('_')
          : null;
        if (composite) {
          for (const component of components) {
            const pin = component.pins.find((entry) => entry.id === composite);
            if (pin) return `${component.id}.${pin.name}`;
          }
        }
        const d = data.device || data.parent || data.element && data.element.device;
        const terminal = data.terminal || data.pin || data;
        const did = d && (d.id || d.did) || terminal.deviceId || terminal.parentId;
        const name = terminal.name || terminal.terminalName || terminal.id || '';
        return did || name ? `${did || '?'}${name ? `.${name}` : ''}` : null;
      };
      let wireData = wire;
      try { if (typeof wire.getData === 'function') wireData = wire.getData() || wire; } catch (_) {}
      // getData() returns the terminal objects. The instance-level `begin`
      // and `end` properties are versioned accessor functions; calling them
      // returns another accessor object in some editor builds, not a terminal.
      const begin = wireData.begin || wire.start || wire.from;
      const finish = wireData.end || wire.to;
      let colour = wireData.color;
      try { if (typeof wire.color === 'function') colour = wire.color(); } catch (_) {}
      const path = [];
      for (const part of [begin, finish]) {
        if (part && typeof part.getPos === 'function') { try { const p = part.getPos(); if (p && Number.isFinite(+p.x)) path.push({ x: +p.x, y: +p.y }); } catch (_) {} }
      }
      return { from: endpointName(begin) || '', to: endpointName(finish) || '', color: colour == null ? null : String(colour), path };
    });
    const stable = !!canvasRect && canvasRect.width > 0 && canvasRect.height > 0;
    return JSON.stringify({ components, wires, viewport: rectJson(canvasRect), viewport_changed: stable ? false : true,
      note: components.some((c) => c.pins.some((p) => p.x == null || p.y == null)) ? 'sebagian koordinat pin tidak dapat ditransformasikan dari runtime; nilai null bukan koordinat tebakan' : null });
  }

  async function circuitSpawnAndSet(args) {
    if (!args || typeof args.type !== 'string' || !args.type.trim()) return JSON.stringify({ error: 'type wajib diisi' });
    settleLoadingOverlay();
    const runtime = window.circuit_editor;
    const circuit = runtime && runtime.root && runtime.root.circuit;
    const picker = runtime && runtime.circuitEditor && runtime.circuitEditor.componentPicker;
    if (!runtime || !circuit || !picker || typeof circuit.createDeviceInstance !== 'function') return JSON.stringify({ error: 'catalog/runtime model unavailable' });
    const entries = (source) => {
      if (!source) return [];
      try {
        if (typeof source.keys === 'function' && typeof source.values === 'function') {
          const keys = Array.from(source.keys()), items = Array.from(source.values());
          return keys.map((key, index) => [String(key), items[index]]).filter((entry) => entry[1] != null);
        }
      } catch (_) {}
      if (typeof source.forEach === 'function') { const out = []; try { source.forEach((value, key) => { if (value != null) out.push([String(key), value]); }); return out; } catch (_) {} }
      return Array.isArray(source) ? source.map((value, index) => [String(index), value]) : [];
    };
    const before = JSON.parse(circuitReadNetlist());
    const query = one('input#q[placeholder="Search"]');
    if (query) {
      query.value = args.type;
      query.dispatchEvent(new Event('input', { bubbles: true }));
      query.dispatchEvent(new Event('change', { bubbles: true }));
      try { picker.doSearch && picker.doSearch(args.type); } catch (_) {}
      await new Promise((resolve) => setTimeout(resolve, 180));
    }
    const wanted = args.type.trim().toLowerCase();
    const items = all('.editor__component_picker__groups__item[data-did]');
    const item = items.find((el) => {
      const title = txt(el.querySelector('.editor__component_picker__groups__item__grid__title') || el).toLowerCase();
      return visible(el) && (title === wanted || title.includes(wanted));
    });
    if (!item) return JSON.stringify({ error: `komponen katalog tidak ditemukan: ${args.type}`, catalogMatches: items.filter(visible).slice(0, 30).map((el) => ({ did: attr(el, ['data-did']), label: txt(el).slice(0, 80) })) });
    const catalogId = attr(item, ['data-did']);
    if (!catalogId) return JSON.stringify({ error: 'item katalog tidak mempunyai data-did' });
    const surface = mainSurface();
    const breadboardEditor = runtime.circuitEditor.breadboardEditor;
    const zoomGroup = breadboardEditor && breadboardEditor.zoomGroup;
    const matrix = zoomGroup && zoomGroup.getScreenCTM && zoomGroup.getScreenCTM();
    if (!surface || !matrix || !matrix.inverse) return JSON.stringify({ error: 'breadboard zoom transform unavailable' });
    const rect = surface.el.getBoundingClientRect();
    const requestedX = Number(args.x), requestedY = Number(args.y);
    if (!Number.isFinite(requestedX) || !Number.isFinite(requestedY) || requestedX < 0 || requestedY < 0 || requestedX >= rect.width || requestedY >= rect.height) return JSON.stringify({ error: 'x,y harus CSS-pixel relatif ke viewport kanvas' });
    const requested = {};
    if (args.value != null) requested[wanted.includes('resistor') ? 'resistance' : 'value'] = args.value;
    if (args.color != null) requested.color = args.color;
    const label = args.label == null ? null : String(args.label);
    const matching = before.components.filter((component) => component.type.toLowerCase().includes(wanted));
    if (matching.length > 1) return JSON.stringify({ error: `lebih dari satu ${args.type} sudah ada; tidak aman memilih instance otomatis`, existing: matching.map((component) => component.id) });
    if (matching.length === 1 && Object.keys(requested).length === 0 && args.rotation == null && !label) {
      return JSON.stringify({ ok: true, component: matching[0], verified: true, idempotent: true, reused_existing: true });
    }
    const numericCatalogId = Number(catalogId);
    const catalogLookupId = catalogId !== '' && Number.isFinite(numericCatalogId) ? numericCatalogId : catalogId;
    const catalogDescription = (() => { try { return runtime.deviceLib.getPackagedDeviceDescription(catalogLookupId); } catch (e) { return null; } })();
    if (!catalogDescription) return JSON.stringify({ error: 'deskripsi katalog tidak dapat dimuat', catalogId });
    const catalogLabels = [catalogDescription.footprint_name, catalogDescription.device && catalogDescription.device.name, catalogDescription.name].filter(Boolean).map((value) => String(value).toLowerCase());
    if (!catalogLabels.length) return JSON.stringify({ error: 'deskripsi katalog tidak mempunyai label komponen', requested: args.type, catalogId });
    const inverse = matrix.inverse();
    const targetScreen = { x: rect.left + requestedX, y: rect.top + requestedY };
    let instance = null, model = null, modelData = null, breadboard = null, componentId = null;
    const collectionEntries = entries(runtime.data && runtime.data.devices);
    const created = matching.length === 0;
    if (!created) {
      const found = collectionEntries.find((entry) => entry[0] === matching[0].id);
      if (!found) return JSON.stringify({ error: 'instance aktif tidak dapat diikat ke model breadboard', existing: matching[0].id });
      componentId = found[0];
      model = found[1];
    } else {
      try {
        instance = circuit.createDeviceInstance(catalogLookupId);
        const beforeIds = new Set(before.components.map((component) => component.id));
        let found = collectionEntries.find((entry) => entry[1] === instance) || null;
        if (!found && instance && typeof instance.getData === 'function') {
          let instanceData = null;
          try { instanceData = instance.getData(); } catch (_) {}
          found = collectionEntries.find((entry) => {
            if (!entry[1] || typeof entry[1].getData !== 'function') return false;
            try { return entry[1].getData() === instanceData; } catch (_) { return false; }
          }) || null;
        }
        if (!found) {
          found = entries(runtime.data && runtime.data.devices).find((entry) => {
            if (beforeIds.has(entry[0]) || !entry[1] || !entry[1].getData) return false;
            let d = null; try { d = entry[1].getData(); } catch (_) { return false; }
            return d && [catalogId, catalogDescription.id, catalogDescription.device && catalogDescription.device.id].some((id) => String(d.did) === String(id));
          }) || null;
        }
        if (found) { componentId = found[0]; model = found[1]; }
        else { model = instance; }
        if (!model) throw new Error('model hasil createDeviceInstance tidak ditemukan');
      } catch (e) {
        if (instance && typeof instance.remove === 'function') { try { instance.remove(); } catch (_) {} }
        return JSON.stringify({ error: `device model spawn gagal: ${String(e)}`, catalogId });
      }
    }
    modelData = model && typeof model.getData === 'function' ? model.getData() : model;
    breadboard = model && typeof model.breadboard === 'function' ? model.breadboard() : modelData && modelData.breadboard;
    if (!breadboard || typeof breadboard.pos !== 'function' || typeof breadboard.setPos !== 'function') {
      if (created && model && typeof model.remove === 'function') { try { model.remove(); } catch (_) {} }
      return JSON.stringify({ error: 'breadboard positioning API unavailable', componentId });
    }
    if (!componentId) {
      const now = entries(runtime.data && runtime.data.devices).find((entry) => entry[1] === model);
      componentId = now ? now[0] : String(modelData.id || modelData.did || catalogId);
    }
    const undoSpawn = () => { if (!created) return; try { if (model && typeof model.remove === 'function') model.remove(); else circuit.removeDevice && circuit.removeDevice(componentId); } catch (_) {} };
    const viewFor = () => entries(breadboard.views).map((entry) => entry[1]).find((view) => view && view.group && view.group.getBoundingClientRect) || null;
    await nextFrame();
    let view = viewFor(), group = view && view.group, currentBounds = group && screenBoundsForGroup(group);
    let graphic = group && group.querySelector('svg[class*=\"cgfx__\"]');
    let graphicBox = graphic && graphic.getBBox && graphic.getBBox();
    let graphicCtm = graphic && graphic.getScreenCTM && graphic.getScreenCTM();
    for (let attempt = 0; attempt < 6 && (!view || !currentBounds || !graphicBox || !graphicCtm); attempt++) {
      await nextFrame();
      view = viewFor();
      group = view && view.group;
      currentBounds = group && screenBoundsForGroup(group);
      graphic = group && group.querySelector('svg[class*=\"cgfx__\"]');
      graphicBox = graphic && graphic.getBBox && graphic.getBBox();
      graphicCtm = graphic && graphic.getScreenCTM && graphic.getScreenCTM();
    }
    if (!view) { undoSpawn(); return JSON.stringify({ error: 'view perangkat baru belum dirender; spawn dibersihkan', catalogId }); }
    if (!currentBounds) { undoSpawn(); return JSON.stringify({ error: 'bounding box model belum tersedia; spawn dibatalkan', catalogId }); }
    if (!graphicBox || !graphicCtm) { undoSpawn(); return JSON.stringify({ error: 'geometri breadboard baru belum siap; spawn dibersihkan', catalogId }); }
    const screenPoints = [
      new DOMPoint(graphicBox.x, graphicBox.y).matrixTransform(graphicCtm),
      new DOMPoint(graphicBox.x + graphicBox.width, graphicBox.y + graphicBox.height).matrixTransform(graphicCtm),
    ];
    const ownWidth = Math.abs(screenPoints[1].x - screenPoints[0].x), ownHeight = Math.abs(screenPoints[1].y - screenPoints[0].y);
    const overlays = occludingOverlays(surface.el);
    const occupied = [
      ...before.components.filter((component) => component.id !== componentId).map((component) => component.bounding_box).filter(Boolean),
      ...overlays,
    ];
    const candidates = [];
    const rowOffsets = [0, 1, -1, 2, -2, 3, -3, 4, -4];
    const colOffsets = [0, -1, 1, -2, 2, -3, 3, -4, 4, -5, 5];
    for (const row of rowOffsets) for (const col of colOffsets) {
      const px = requestedX + col * 96, py = requestedY + row * 84;
      if (px < ownWidth / 2 + 12 || py < ownHeight / 2 + 12 || px >= rect.width - ownWidth / 2 - 12 || py >= rect.height - ownHeight / 2 - 12) continue;
      candidates.push({ x: rect.left + px, y: rect.top + py, dist: Math.abs(row) + Math.abs(col) });
    }
    candidates.sort((a, b) => a.dist - b.dist);
    const placement = candidates.find((p) => {
      const box = { x: p.x - ownWidth / 2, y: p.y - ownHeight / 2, width: ownWidth, height: ownHeight };
      const clear = occupied.every((b) => box.x + box.width + 12 <= b.x || b.x + b.width + 12 <= box.x || box.y + box.height + 12 <= b.y || b.y + b.height + 12 <= box.y);
      return clear && !isPointOccluded(p.x, p.y, surface.el);
    });
    if (!placement) { undoSpawn(); return JSON.stringify({ error: 'sel kosong yang cukup tidak ditemukan; spawn dibersihkan', viewport: before.viewport }); }
    try {
      const currentPosition = breadboard.pos();
      const screenDx = placement.x - (currentBounds.x + currentBounds.width / 2);
      const screenDy = placement.y - (currentBounds.y + currentBounds.height / 2);
      const modelDeltaX = inverse.a * screenDx + inverse.c * screenDy;
      const modelDeltaY = inverse.b * screenDx + inverse.d * screenDy;
      breadboard.setPos(currentPosition.add(new currentPosition.constructor(modelDeltaX, modelDeltaY)));
      if (args.rotation != null && typeof breadboard.angle === 'function') breadboard.angle(Number(args.rotation) * Math.PI / 180);
      const setter = model && typeof model.setProperty === 'function' ? model.setProperty.bind(model) : modelData && typeof modelData.setProperty === 'function' ? modelData.setProperty.bind(modelData) : null;
      for (const [key, value] of Object.entries(requested)) {
        if (!setter) throw new Error(`property setter unavailable: ${key}`);
        setter(key, true, value, key === 'resistance' && typeof value === 'number' ? 'none' : null);
      }
      if (label && typeof model.setName === 'function') model.setName(label);
    } catch (e) { undoSpawn(); return JSON.stringify({ error: `set position/property gagal: ${String(e)}`, catalogId }); }
    await nextFrame();
    await nextFrame();
    const after = JSON.parse(circuitReadNetlist());
    const verified = after.components.find((component) => component.id === componentId);
    if (!verified) { undoSpawn(); return JSON.stringify({ error: 'component tidak muncul di netlist setelah spawn; model dibersihkan', componentId }); }
    const propertyErrors = Object.entries(requested).filter(([key, value]) => String(verified.properties[key]) !== String(value));
    if (propertyErrors.length) { undoSpawn(); return JSON.stringify({ error: 'property verification gagal; model dibersihkan', componentId, requested, actual: verified.properties }); }
    const placed = verified.bounding_box;
    if (!placed || Math.abs(placed.x + placed.width/2 - placement.x) > Math.max(5, ownWidth * 0.08) || Math.abs(placed.y + placed.height/2 - placement.y) > Math.max(5, ownHeight * 0.08)) {
      undoSpawn(); return JSON.stringify({ error: 'screen-position verification gagal; model dibersihkan', componentId, requestedCenter: placement, actualBounds: placed });
    }
    return JSON.stringify({ ok: true, component: verified, verified: true, catalogId, requestedCenter: placement });
  }

  function circuitFinalizeSpawnAndSet(args) {
    const runtime = window.circuit_editor;
    if (!runtime || !Array.isArray(args.beforeIds)) return JSON.stringify({ error: 'invalid spawn finalization state' });
    const beforeIds = new Set(args.beforeIds.map(String));
    const after = JSON.parse(circuitReadNetlist());
    const wanted = String(args.type || '').toLowerCase();
    let created = after.components.find((component) => !beforeIds.has(component.id) &&
      (component.type.toLowerCase().includes(wanted) || component.id === String(args.catalogDid || '')));
    if (!created) return JSON.stringify({ error: 'spawn belum terverifikasi setelah input CDP', beforeCount: beforeIds.size, afterCount: after.components.length });
    const beforeComponent = (args.beforeComponents || []).find((component) => component.id === created.id);
    if (beforeComponent) {
      const requestedProps = {};
      if (args.value != null) requestedProps[String(args.type).toLowerCase().includes('resistor') ? 'resistance' : 'value'] = args.value;
      if (args.color != null) requestedProps.color = args.color;
      if (args.label != null) requestedProps.name = args.label;
      const propsAlreadyMatch = Object.entries(requestedProps).every(([key, value]) => String(beforeComponent.properties && beforeComponent.properties[key]) === String(value));
      const rotationAlreadyMatches = args.rotation == null || Math.abs(Number(beforeComponent.rotation) - Number(args.rotation)) <= 0.001;
      if (propsAlreadyMatch && rotationAlreadyMatches) return JSON.stringify({ ok: true, component: beforeComponent, verified: true, idempotent: true, catalogDid: args.catalogDid || null });
    }
    const collection = runtime.data && runtime.data.devices;
    const modelEntry = entries(collection).find(([key]) => String(key) === created.id);
    const model = modelEntry && modelEntry[1];
    let modelData = model;
    try { if (model && model.getData) modelData = model.getData() || model; } catch (_) {}
    if (args.rotation != null) {
      if (typeof runtime.root.circuit.rotate !== 'function') return JSON.stringify({ error: 'rotasi tidak tersedia pada runtime', spawned: created.id });
      try { runtime.root.circuit.rotate(created.id, Number(args.rotation)); }
      catch (e) { return JSON.stringify({ error: `rotate gagal: ${String(e)}`, spawned: created.id }); }
    }
    const props = {};
    if (args.value != null) props[String(args.type).toLowerCase().includes('resistor') ? 'resistance' : 'value'] = args.value;
    if (args.color != null) props.color = args.color;
    if (args.label != null) props.name = args.label;
    if (Object.keys(props).length) {
      const setter = model && typeof model.setProperty === 'function' ? model.setProperty.bind(model)
        : modelData && typeof modelData.setProperty === 'function' ? modelData.setProperty.bind(modelData) : null;
      if (!setter) return JSON.stringify({ error: 'property setter tidak tersedia pada komponen hasil spawn', spawned: created.id, requested: props });
      for (const [key, value] of Object.entries(props)) {
        try {
          const detail = created.property_details && created.property_details[key];
          const prefix = key === 'resistance' && typeof value === 'number' ? 'none' : (detail && detail.prefix) || null;
          setter(key, true, value, prefix);
        } catch (e) { return JSON.stringify({ error: `setProperty ${key} gagal: ${String(e)}`, spawned: created.id }); }
      }
    }
    const verified = JSON.parse(circuitReadNetlist());
    created = verified.components.find((component) => component.id === created.id) || created;
    if (args.rotation != null && Math.abs(Number(created.rotation) - Number(args.rotation)) > 0.001) {
      return JSON.stringify({ error: 'rotasi tidak terverifikasi pada model setelah set', spawned: created.id, requested: args.rotation, actual: created.rotation });
    }
    for (const [key, value] of Object.entries(props)) {
      if (created.properties[key] == null || String(created.properties[key]) !== String(value)) {
        return JSON.stringify({ error: `properti ${key} tidak terverifikasi setelah set`, spawned: created.id, requested: value, actual: created.properties[key] ?? null });
      }
    }
    return JSON.stringify({ ok: true, component: created, verified: true, catalogDid: args.catalogDid || null });
  }

  // Validate one planned wire against the live surface and snapshot the current
  // wire count. Rust dispatches the actual CDP events so no page-side script
  // can impersonate the browser input channel.
  function circuitDragWire(args) {
    if (!args || !args.from || !args.to || !Array.isArray(args.points) || args.points.length < 2) {
      return JSON.stringify({ error: 'wire requires endpoints and at least two path points' });
    }
    settleLoadingOverlay();
    const runtime = window.circuit_editor;
    const circuit = runtime && runtime.root && runtime.root.circuit;
    if (!runtime || !circuit) return JSON.stringify({ error: 'circuit runtime/model unavailable' });
    const surface = mainSurface();
    if (!surface) return JSON.stringify({ error: 'circuit drawing surface unavailable' });
    const rect = surface.el.getBoundingClientRect();
    const points = args.points.map((entry) => ({ x: Number(entry.x), y: Number(entry.y) }));
    if (points.some((p) => !Number.isFinite(p.x) || !Number.isFinite(p.y))) {
      return JSON.stringify({ error: 'wire path contains non-finite coordinates' });
    }
    const start = points[0], end = points[points.length - 1];
    const inside = (p) => p.x >= rect.left && p.x <= rect.right && p.y >= rect.top && p.y <= rect.bottom;
    if (!inside(start) || !inside(end)) return JSON.stringify({ error: 'wire endpoints fall outside the live circuit surface' });
    const occStart = isPointOccluded(start.x, start.y, surface.el);
    if (occStart) return JSON.stringify({ error: `wire start endpoint (${start.x}, ${start.y}) is occluded by UI (${occStart})` });
    const occEnd = isPointOccluded(end.x, end.y, surface.el);
    if (occEnd) return JSON.stringify({ error: `wire end endpoint (${end.x}, ${end.y}) is occluded by UI (${occEnd})` });
    const netlist = JSON.parse(circuitReadNetlist());
    if (netlist.error) return JSON.stringify({ error: netlist.error });
    return JSON.stringify({ ok: true, wireCountBefore: netlist.wires.length, from: args.from, to: args.to, points });
  }

  function circuitVerifyWire(args) {
    const netlist = JSON.parse(circuitReadNetlist());
    if (netlist.error) return JSON.stringify({ error: netlist.error });
    const normalized = (value) => String(value || '').toLowerCase();
    const matches = netlist.wires.filter((wire) =>
      (normalized(wire.from) === normalized(args.from) && normalized(wire.to) === normalized(args.to)) ||
      (normalized(wire.from) === normalized(args.to) && normalized(wire.to) === normalized(args.from)));
    const added = netlist.wires.length > Number(args.wireCountBefore || 0);
    if (!matches.length && !added) {
      return JSON.stringify({ error: 'wire was not present in the updated netlist after mouse drag', verified: false,
        wireCountBefore: args.wireCountBefore, wireCountAfter: netlist.wires.length, from: args.from, to: args.to });
    }
    return JSON.stringify({ ok: true, verified: true, from: args.from, to: args.to,
      matchedEndpoints: matches.length > 0, wireCountBefore: args.wireCountBefore,
      wireCountAfter: netlist.wires.length, wire: matches[0] || netlist.wires[netlist.wires.length - 1] });
  }

  // Names of globals that plausibly hold editor state — used by Phase 2 to
  // locate the circuit model without guessing.
  function candidateGlobals() {
    const skip = new Set([
      'window', 'self', 'document', 'location', 'navigator', 'top', 'parent',
      'frames', 'localStorage', 'sessionStorage', 'indexedDB', 'caches',
    ]);
    const out = [];
    for (const key of Object.keys(window)) {
      if (skip.has(key)) continue;
      if (!/circuit|editor|tinkercad|sim|board|workspace|scene|graph|design|app|store/i.test(key)) continue;
      let kind = typeof window[key];
      let size = null;
      try {
        const value = window[key];
        if (value && typeof value === 'object') size = Object.keys(value).length;
      } catch (_) { /* getters may throw */ }
      out.push({ name: key, kind, keys: size });
      if (out.length >= 40) break;
    }
    return out;
  }

  function editorChrome() {
    const header = one('header') || one('[class*="toolbar" i]') || one('[class*="header" i]');
    return {
      hasCodeEditor: !!one('textarea, .monaco-editor, [class*="code-editor" i], [class*="CodeMirror"]'),
      hasSerialMonitor: /serial monitor/i.test(document.body.innerText || ''),
      hasComponentPanel: !!one('[class*="component" i], [class*="sidebar" i], [class*="palette" i]'),
      toolbarText: header ? txt(header).slice(0, 200) : null,
      documentTitle: document.title || null,
    };
  }

  function probe() {
    settleLoadingOverlay();
    return JSON.stringify({
      bridgeVersion: VERSION,
      url: location.href,
      host: location.hostname,
      path: location.pathname,
      title: document.title || null,
      mode: detectMode(),
      readyState: document.readyState,
      viewport: {
        innerWidth: window.innerWidth,
        innerHeight: window.innerHeight,
        devicePixelRatio: window.devicePixelRatio || 1,
      },
      surface: surfaceInfo(),
      simulationControls: simulationControls(),
      errors: errorTexts(),
      editor: editorChrome(),
      candidateGlobals: candidateGlobals(),
      hasBridge: true,
    });
  }

  // Two samples of the surface geometry; identical rects mean the canvas has
  // settled and coordinates derived from it are deterministic. `stable` is null
  // when there is no circuit surface at all (login page, dashboard).
  function geometryBaseline() {
    const first = surfaceInfo();
    const t0 = performance.now();
    while (performance.now() - t0 < 120) { /* spin ~2 frames */ }
    const second = surfaceInfo();
    const same =
      first && second
        ? first.rect.x === second.rect.x &&
          first.rect.y === second.rect.y &&
          first.rect.width === second.rect.width &&
          first.rect.height === second.rect.height
        : null;
    return JSON.stringify({
      stable: same,
      hasSurface: !!second,
      surface: second || first,
      viewport: {
        innerWidth: window.innerWidth,
        innerHeight: window.innerHeight,
        devicePixelRatio: window.devicePixelRatio || 1,
      },
      scroll: { x: window.scrollX, y: window.scrollY },
    });
  }

  function countNodes() {
    return JSON.stringify({
      elements: document.getElementsByTagName('*').length,
      canvases: all('canvas').length,
      svgs: all('svg').length,
    });
  }

  // ---- Phase 3B: Code panel + simulation ----
  //
  // Tinkercad keeps the program in two places: the CodeMirror instance that
  // renders it (ed.code_editor.codeMirror) and the device model property
  // "Code" that the AVR-GCC build actually compiles. Injecting through the
  // editor alone is fragile (auto-indent, debounced change handlers), so the
  // bridge writes the editor value and then verifies-and-repairs the model
  // property, reporting exactly which steps ran.
  const nodeOf = (el) => (el && el.jquery ? el[0] : el);
  const panelText = (el) => {
    const node = nodeOf(el);
    if (!node) return '';
    return ((node.innerText || node.textContent || node.value || '') + '').trim();
  };

  function codeRuntime() {
    const runtime = window.circuit_editor;
    const ed = runtime && runtime.circuitEditor;
    if (!ed) return null;
    return { ed, cp: ed.codePanel || null, cel: ed.code_editor || null, sim: ed.simulatorGui || null };
  }

  function deviceModels() {
    const runtime = window.circuit_editor;
    const collection = runtime && runtime.data && runtime.data.devices;
    const out = new Map();
    if (!collection) return out;
    try {
      if (typeof collection.keys === 'function' && typeof collection.values === 'function') {
        const keys = Array.from(collection.keys());
        const items = Array.from(collection.values());
        keys.forEach((key, index) => { if (items[index] != null) out.set(String(key), items[index]); });
      }
    } catch (_) {}
    return out;
  }

  // Tinkercad exposes no documented "component damaged" API, so damage is a
  // heuristic: scan device-model keys, visible DOM classes/labels, and the
  // serial text for burn/overload/damage words. The result says which channels
  // were checked so a false negative is visible rather than silent.
  function damageSignals() {
    const words = /burn|damag|overload|smoke|broken|short[- ]?circuit/i;
    const out = { damaged: false, model_hits: [], dom_hits: [], serial_hits: [], checked: ['device-model', 'dom', 'serial'] };
    for (const [id, model] of deviceModels()) {
      let data = null;
      try { data = model && model.getData ? model.getData() : model; } catch (_) {}
      if (!data) continue;
      for (const key of Object.keys(data)) {
        if (!words.test(key)) continue;
        const value = data[key];
        if (value === false || value == null || value === 0 || value === '') continue;
        out.model_hits.push({ id, key, value: String(value).slice(0, 60) });
      }
    }
    const seen = new Set();
    for (const el of all('[class],[aria-label],[title]')) {
      const cls = String((el.className && el.className.baseVal) || el.className || '');
      const label = (el.getAttribute && (el.getAttribute('aria-label') || el.getAttribute('title'))) || '';
      if (!words.test(cls) && !words.test(label)) continue;
      if (!visible(el)) continue;
      const key = cls + '|' + label;
      if (seen.has(key)) continue;
      seen.add(key);
      out.dom_hits.push({ cls: cls.slice(0, 80), label: label.slice(0, 80) });
      if (out.dom_hits.length >= 6) break;
    }
    const rt = codeRuntime();
    const serial = rt && rt.cp ? panelText(rt.cp.$serialText) : '';
    for (const line of serial.split('\n')) {
      if (words.test(line)) out.serial_hits.push(line.trim().slice(0, 120));
      if (out.serial_hits.length >= 6) break;
    }
    out.damaged = out.model_hits.length > 0 || out.dom_hits.length > 0 || out.serial_hits.length > 0;
    return out;
  }

  function codeSimStatus() {
    const rt = codeRuntime();
    if (!rt || !rt.cp) return JSON.stringify({ error: 'code panel unavailable — this page has no Circuits code editor' });
    const cp = rt.cp;
    const cm = rt.cel && rt.cel.codeMirror;
    const value = cm && typeof cm.getValue === 'function' ? cm.getValue() : null;
    return JSON.stringify({
      ok: true,
      mode: cp.mode || null,
      modes: cp.modeEnum || null,
      text_editor_visible: !!cp.textEditorVisible,
      block_editor_visible: !!cp.blockEditorVisible,
      serial_visible: !!cp.serialVisible,
      error_visible: !!cp.errorVisible,
      simulating: !!cp.isSimulating,
      simulator_running: rt.sim ? !!rt.sim.running : null,
      programmable_components: cp.programmableComponents ? cp.programmableComponents.length : 0,
      code_length: value == null ? null : value.length,
      code_head: value == null ? null : value.slice(0, 200),
      compile_error: cp.errorVisible ? (panelText(cp.$error) || null) : null,
      serial_text: panelText(cp.$serialText),
      damage: damageSignals(),
    });
  }

  function circuitSetCode(args) {
    const rt = codeRuntime();
    if (!rt || !rt.cp) return JSON.stringify({ error: 'code panel unavailable' });
    const cp = rt.cp;
    const cel = rt.cel;
    const code = args && typeof args.code === 'string' ? args.code : '';
    if (!code.trim()) return JSON.stringify({ error: 'code is required for action=set_code' });
    if (!cp.programmableComponents || cp.programmableComponents.length === 0) {
      return JSON.stringify({ error: 'no programmable component on this circuit — spawn an Arduino Uno first' });
    }
    const cm = cel && cel.codeMirror;
    if (!cm || typeof cm.setValue !== 'function') return JSON.stringify({ error: 'code editor instance unavailable (codeMirror missing)' });
    const steps = [];
    if (cp.mode !== cp.modeEnum.TEXT) {
      try { cp.setMode(cp.modeEnum.TEXT); steps.push('panel:mode=Text'); }
      catch (e) { steps.push('panel:mode-error=' + String(e)); }
    }
    // Prefer the editor's own setCode(): it resets the ShareJS dirty flag
    // (cwu) and syncs model + ShareJS + CodeMirror, so Start Simulation
    // treats the source as a real edit and recompiles. A bare
    // cm.setValue() (origin 'setValue') is NOT marked dirty and Start
    // silently re-runs the previously compiled binary with no diagnostic —
    // live-verified 2026-12-12 (syntax-error sketch via setValue ran the
    // old CIRCUIT_OK binary and reported a false compile success).
    let usedSetCode = false;
    if (cel && typeof cel.setCode === 'function') {
      try { cel.setCode(code); usedSetCode = true; steps.push('editor:setCode'); }
      catch (e) { steps.push('editor:setCode-error=' + String(e)); }
    }
    if (!usedSetCode) {
      try { cm.setValue(code); steps.push('editor:setValue'); }
      catch (e) { return JSON.stringify({ error: 'code injection failed: ' + String(e), steps }); }
    }
    try { if (typeof cm.markClean === 'function') cm.markClean(); } catch (_) {}
    // Report which path actually wrote the source so callers can gate
    // compile evidence on it: 'cel.setCode' recompiles on Start, plain
    // 'cm.setValue' silently re-runs the previous binary.
    steps.push(usedSetCode ? 'mode:cel.setCode' : 'mode:cm.setValue');
    const readStored = () => {
      const netlist = JSON.parse(circuitReadNetlist());
      const target = (netlist.components || []).find((component) => component.properties && typeof component.properties.Code === 'string');
      return target ? target.properties.Code : null;
    };
    let stored = readStored();
    if (stored !== code) {
      const active = cel && cel.activeDevice;
      const writer = active && typeof active.setProperty === 'function' ? active.setProperty.bind(active) : null;
      if (writer) {
        try { writer('Code', true, code, 'code'); steps.push('model:setProperty'); }
        catch (e) { steps.push('model:setProperty-error=' + String(e)); }
        stored = readStored();
      }
    } else {
      steps.push('model:synced-by-editor');
    }
    return JSON.stringify({
      ok: stored === code,
      injected: stored === code,
      steps,
      mode: cp.mode,
      text_editor_visible: !!cp.textEditorVisible,
      stored_length: stored == null ? null : stored.length,
      stored_head: stored == null ? null : stored.slice(0, 200),
    });
  }

  function simulationMenu() {
    const rt = codeRuntime();
    const container = rt && rt.sim && rt.sim.simulationContainer;
    const scoped = container && container.querySelector ? container.querySelector('.js-simulation-menu') : null;
    return scoped || one('.js-simulation-menu');
  }

  function circuitSimStart() {
    const rt = codeRuntime();
    if (!rt || !rt.cp) return JSON.stringify({ error: 'code panel unavailable' });
    settleLoadingOverlay();
    if (rt.cp.programmableComponents && rt.cp.programmableComponents.length === 0) {
      return JSON.stringify({ error: 'no programmable component on this circuit' });
    }
    if (rt.cp.isSimulating) return JSON.stringify({ ok: true, already_running: true, simulating: true });
    let serialOpened = false;
    if (!rt.cp.serialVisible && typeof rt.cp.showSerial === 'function') {
      try { rt.cp.showSerial(true); serialOpened = true; } catch (_) {}
    }
    const menu = simulationMenu();
    if (!menu) return JSON.stringify({ error: 'simulation control (.js-simulation-menu) not found' });
    const label = txt(menu) || null;
    menu.click();
    return JSON.stringify({ ok: true, clicked: true, label, serial_opened: serialOpened, simulating: !!rt.cp.isSimulating });
  }

  function circuitSimStop() {
    const rt = codeRuntime();
    if (!rt || !rt.cp) return JSON.stringify({ error: 'code panel unavailable' });
    if (!rt.cp.isSimulating) return JSON.stringify({ ok: true, already_stopped: true, simulating: false });
    const menu = simulationMenu();
    if (!menu) return JSON.stringify({ error: 'simulation control (.js-simulation-menu) not found' });
    menu.click();
    return JSON.stringify({ ok: true, clicked: true, label: txt(menu) || null, simulating: !!rt.cp.isSimulating });
  }

  function circuitSerialRead() {
    const rt = codeRuntime();
    if (!rt || !rt.cp) return JSON.stringify({ error: 'code panel unavailable' });
    const text = panelText(rt.cp.$serialText);
    const lines = text.split('\n').map((line) => line.trimEnd()).filter((line) => line.length > 0);
    return JSON.stringify({ ok: true, visible: !!rt.cp.serialVisible, text, lines, line_count: lines.length, compile_error: rt.cp.errorVisible ? (panelText(rt.cp.$error) || null) : null });
  }

  function circuitSerialWrite(args) {
    const rt = codeRuntime();
    if (!rt || !rt.cp) return JSON.stringify({ error: 'code panel unavailable' });
    const text = args && typeof args.input === 'string' ? args.input : '';
    if (!text.length) return JSON.stringify({ error: 'input is required for action=serial_write' });
    const cp = rt.cp;
    if (!cp.serialVisible && typeof cp.showSerial === 'function') {
      try { cp.showSerial(true); } catch (_) {}
    }
    const input = cp.$serialInput;
    if (!input || !input.length) return JSON.stringify({ error: 'serial monitor input not found' });
    input.val(text);
    const send = cp.$serialSend;
    if (send && send.length) send.removeClass('disabled');
    if (typeof cp.serialSend === 'function') {
      try { cp.serialSend(); return JSON.stringify({ ok: true, sent: text, via: 'codePanel.serialSend' }); }
      catch (e) { return JSON.stringify({ error: 'serialSend failed: ' + String(e) }); }
    }
    if (send && send.length) { send[0].click(); return JSON.stringify({ ok: true, sent: text, via: 'click' }); }
    return JSON.stringify({ error: 'serial send control unavailable' });
  }

  // ---- ShareJS-aware code editing ----
  //
  // Tinkercad's code editor is backed by ShareJS and only treats edits that
  // arrive as text input as a sketch change; a CodeMirror setValue() carries
  // origin 'setValue', is not marked dirty, and Start Simulation then re-runs
  // the previously compiled binary with no compiler diagnostic. These helpers
  // let the Rust side focus the editor, select everything and type the source
  // through CDP so a real compile happens.
  function codeEditorState() {
    const rt = codeRuntime();
    if (!rt) return JSON.stringify({ error: 'code panel unavailable — this page has no Circuits code editor' });
    const cm = rt.cel && rt.cel.codeMirror;
    if (!cm) return JSON.stringify({ error: 'codeMirror missing' });
    const wrap = cm.getWrapperElement ? cm.getWrapperElement() : null;
    const r = wrap && wrap.getBoundingClientRect ? wrap.getBoundingClientRect() : null;
    return JSON.stringify({
      ok: true,
      rect: r ? { x: r.x, y: r.y, width: r.width, height: r.height } : null,
      length: cm.getValue().length,
      head: cm.getValue().slice(0, 120),
      focused: cm.hasFocus ? cm.hasFocus() : null,
      mode: rt.cp ? rt.cp.mode : null,
    });
  }

  function codeEditorFocusSelect() {
    const rt = codeRuntime();
    if (!rt) return JSON.stringify({ error: 'code panel unavailable' });
    const cm = rt.cel && rt.cel.codeMirror;
    if (!cm) return JSON.stringify({ error: 'codeMirror missing' });
    if (rt.cp && rt.cp.modeEnum && rt.cp.mode !== rt.cp.modeEnum.TEXT) {
      try { rt.cp.setMode(rt.cp.modeEnum.TEXT); } catch (_) {}
    }
    try { cm.focus(); } catch (_) {}
    try { cm.execCommand('selectAll'); } catch (_) {}
    const wrap = cm.getWrapperElement ? cm.getWrapperElement() : null;
    const r = wrap && wrap.getBoundingClientRect ? wrap.getBoundingClientRect() : null;
    return JSON.stringify({
      ok: true,
      rect: r ? { x: r.x, y: r.y, width: r.width, height: r.height } : null,
      selection: cm.getSelection().length,
      focused: cm.hasFocus ? cm.hasFocus() : null,
    });
  }

  function codeEditorValue() {
    const rt = codeRuntime();
    const cm = rt && rt.cel && rt.cel.codeMirror;
    if (!cm) return JSON.stringify({ error: 'codeMirror missing' });
    return JSON.stringify({ ok: true, length: cm.getValue().length, value: cm.getValue() });
  }

  // Fresh screen coordinates for one endpoint. A pan, zoom or Tinkercad's own
  // auto-fit can move every component between planning and clicking, so the
  // coordinates are re-derived immediately before each mouse event.
  function endpointPoint(args) {
    const netlist = JSON.parse(circuitReadNetlist());
    if (netlist.error) return JSON.stringify({ error: netlist.error });
    const wanted = String((args && args.endpoint) || '');
    const dot = wanted.lastIndexOf('.');
    if (dot <= 0) return JSON.stringify({ error: `endpoint '${wanted}' is not component.pin` });
    const componentId = wanted.slice(0, dot);
    const pinName = wanted.slice(dot + 1);
    const component = (netlist.components || []).find((c) => String(c.id) === componentId);
    if (!component) return JSON.stringify({ error: `component '${componentId}' not in netlist` });
    const pin = (component.pins || []).find((p) => String(p.name) === pinName);
    if (!pin) return JSON.stringify({ error: `component '${componentId}' has no pin '${pinName}'` });
    if (pin.x == null || pin.y == null) return JSON.stringify({ error: `pin '${wanted}' has no screen coordinate` });
    return JSON.stringify({ ok: true, endpoint: wanted, x: pin.x, y: pin.y });
  }

  // Search a small grid around a pin for click points whose element stack
  // is NOT topped by an existing wire-segment path. Live E2E (2026-12-10):
  // after the Resistor->LED Anode wire exists, its horizontal segment lies
  // directly over the LED Cathode hole, so elementsFromPoint(cathode)
  // returns path.wire-segment first and a click there selects the wire
  // instead of arming a new one. A few px above the centre (on the leg's
  // vertical hit line) the pin element is topmost and the click arms
  // placement. Candidates are ordered by distance from the pin centre so
  // the first qualifying point is the closest safe landing spot.
  function probePinClickPoints(args) {
    const base = JSON.parse(endpointPoint(args));
    if (base.error) return JSON.stringify(base);
    const offsets = [];
    for (let dy = -8; dy <= 4; dy += 2) {
      for (let dx = -6; dx <= 6; dx += 2) offsets.push([dx, dy]);
    }
    offsets.sort((a, b) => (a[0] * a[0] + a[1] * a[1]) - (b[0] * b[0] + b[1] * b[1]));
    const clsOf = (el) => {
      const c = el.className;
      return String(c && c.baseVal !== undefined ? c.baseVal : c || '');
    };
    const points = [];
    for (const [dx, dy] of offsets) {
      const x = base.x + dx;
      const y = base.y + dy;
      const stack = document.elementsFromPoint(x, y);
      if (!stack.length) continue;
      const hasWireAbove = stack.some(
        (el, i) => i < 3 && el.tagName === 'path' && clsOf(el).includes('wire-segment'),
      );
      if (!hasWireAbove) points.push({ x, y, dx, dy });
      if (points.length >= 3) break;
    }
    return JSON.stringify({ ok: true, endpoint: base.endpoint, points });
  }

  function serialClear() {
    const rt = codeRuntime();
    const cp = rt && rt.cp;
    if (!cp) return JSON.stringify({ error: 'code panel unavailable' });
    const before = panelText(cp.$serialText).length;
    let via = null;
    if (typeof cp.clearActiveSerialText === 'function') {
      try { cp.clearActiveSerialText(); via = 'clearActiveSerialText'; } catch (_) {}
    }
    if (via == null && cp.$serialClear && cp.$serialClear.length) {
      try { cp.$serialClear.click(); via = 'click'; } catch (_) {}
    }
    return JSON.stringify({ ok: via != null, via, before_length: before, after_length: panelText(cp.$serialText).length });
  }

  window.__tkBridge = {
    v: VERSION,
    probe,
    geometryBaseline,
    surfaceInfo,
    countNodes,
    mode: detectMode,
    settleLoadingOverlay,
    circuitReadNetlist,
    circuitSpawnAndSet,
    circuitFinalizeSpawnAndSet,
    circuitDragWire,
    circuitVerifyWire,
    endpointPoint,
    probePinClickPoints,
    codeSimStatus,
    circuitSetCode,
    codeEditorState,
    codeEditorFocusSelect,
    codeEditorValue,
    serialClear,
    circuitSimStart,
    circuitSimStop,
    circuitSerialRead,
    circuitSerialWrite,
  };
  return 'installed';
})()
