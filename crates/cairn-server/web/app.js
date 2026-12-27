(() => {
  'use strict';

  const bootstrapToken =
    new URLSearchParams(location.hash.replace(/^#/, '')).get('token') || '';

  const state = {
    tab: 'map',
    map: null,
    selectedTopic: null,
    status: null,
    conflicts: null,
    runId: null,
    compiling: false,
    lastAsk: null,
    sse: null,
    recentSources: [],
  };

  const $ = (selector, root = document) => root.querySelector(selector);
  const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));
  const SVG_NS = 'http://www.w3.org/2000/svg';

  function esc(value) {
    return String(value == null ? '' : value).replace(/[&<>"']/g, (ch) => ({
      '&': '&amp;',
      '<': '&lt;',
      '>': '&gt;',
      '"': '&quot;',
      "'": '&#39;',
    })[ch]);
  }

  function shortId(id) {
    return id ? String(id).slice(0, 8) : '—';
  }

  function truncate(value, max) {
    const text = String(value || '');
    return text.length > max ? `${text.slice(0, max - 1)}…` : text;
  }

  function slugTitle(slug) {
    return String(slug || '')
      .split(/[-_]/)
      .filter(Boolean)
      .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
      .join(' ') || String(slug || '');
  }

  function fmtTime(unixSeconds) {
    if (!unixSeconds) return '—';
    const date = new Date(unixSeconds * 1000);
    const pad = (n) => String(n).padStart(2, '0');
    return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
  }

  function fmtRelative(unixSeconds) {
    if (!unixSeconds) return '—';
    const delta = Math.max(0, Math.floor(Date.now() / 1000) - unixSeconds);
    if (delta < 60) return '방금 전';
    if (delta < 3600) return `${Math.floor(delta / 60)}분 전`;
    if (delta < 86400) return `${Math.floor(delta / 3600)}시간 전`;
    if (delta < 86400 * 30) return `${Math.floor(delta / 86400)}일 전`;
    return fmtTime(unixSeconds).slice(0, 10);
  }

  function toast(message, kind = 'ok') {
    const root = $('#toast-root');
    if (!root) return;
    const node = document.createElement('div');
    node.className = `toast ${kind === 'error' ? 'error' : ''}`;
    node.textContent = message;
    root.appendChild(node);
    setTimeout(() => node.remove(), 3600);
  }

  async function establishSession() {
    if (!bootstrapToken) return;
    const response = await fetch('/api/session', {
      method: 'POST',
      headers: { 'X-Cairn-Token': bootstrapToken },
      credentials: 'same-origin',
    });
    if (!response.ok) {
      throw new Error(`세션을 만들지 못했습니다. (HTTP ${response.status})`);
    }
    history.replaceState(null, '', `${location.pathname}${location.search}`);
  }

  async function api(path, options = {}) {
    const headers = new Headers(options.headers || {});
    let body = options.body;
    if (body && !(body instanceof FormData) && typeof body !== 'string') {
      body = JSON.stringify(body);
      headers.set('Content-Type', 'application/json');
    }
    const response = await fetch(path, { ...options, headers, body, credentials: 'same-origin' });
    const text = await response.text();
    let data = null;
    if (text) {
      try {
        data = JSON.parse(text);
      } catch {
        data = text;
      }
    }
    if (!response.ok) {
      const message =
        data && typeof data === 'object' && data.error
          ? data.error
          : typeof data === 'string' && data
            ? data
            : `HTTP ${response.status}`;
      throw new Error(message);
    }
    return data;
  }

  /* ------------------------------------------------------------------ */
  /* Navigation and status                                              */
  /* ------------------------------------------------------------------ */

  function switchTab(tab, updateHash = true) {
    if (!['map', 'ingest', 'ask', 'review'].includes(tab)) tab = 'map';
    state.tab = tab;
    $$('.tab').forEach((button) => {
      const active = button.dataset.tab === tab;
      button.classList.toggle('active', active);
      button.setAttribute('aria-selected', active ? 'true' : 'false');
    });
    $$('.view').forEach((view) => {
      view.classList.toggle('active', view.id === `view-${tab}`);
    });
    if (updateHash) {
      history.replaceState(null, '', `${location.pathname}${location.search}#${tab}`);
    }
    if (tab === 'ask') {
      renderAskMap();
    }
    if (tab === 'review') {
      loadConflicts().catch((error) => toast(error.message, 'error'));
      loadStatus().catch(() => {});
    }
    if (tab === 'map') {
      if (state.map) renderMainMap();
    }
  }

  function renderStatusBar(status) {
    const bar = $('#statusbar');
    if (!bar || !status) return;
    const stale = (status.stale_nodes || []).length;
    const expiring = (status.expiring_soon || []).length;
    const failed = (status.failed_queue || []).length;
    const git = status.git || {};
    bar.innerHTML = `
      <span class="chip" data-testid="status-nodes"><span class="chip-label">노드</span>${status.node_count}</span>
      <span class="chip ${status.pending_queue ? 'warn' : ''}" data-testid="status-queue"><span class="chip-label">대기열</span>${status.pending_queue}</span>
      ${failed ? `<span class="chip warn" data-testid="status-failed"><span class="chip-label">실패</span>${failed}</span>` : ''}
      <span class="chip ${stale + expiring ? 'warn' : ''}" data-testid="status-stale"><span class="chip-label">만료·예정</span>${stale + expiring}</span>
      <span class="chip ${git.dirty ? 'warn' : 'ok'}" data-testid="status-git"><span class="chip-label">Git</span>${esc(git.branch || '—')} · ${git.is_repo ? (git.dirty ? '변경' : '깨끗') : '없음'}</span>
      <span class="chip accent" data-testid="status-llm"><span class="chip-label">LLM</span>${esc(status.llm_adapter || '—')}</span>
    `;
  }

  function renderHealth(status) {
    const grid = $('#health-grid');
    if (!grid || !status) return;
    const stale = (status.stale_nodes || []).length;
    const expiring = (status.expiring_soon || []).length;
    const git = status.git || {};
    grid.innerHTML = `
      <div class="health-card ok">
        <span class="health-label">총 노드</span>
        <span class="health-value">${status.node_count}</span>
        <span class="health-sub">활성 ${status.active_nodes} · 모순 ${status.conflicting_nodes} · 대체 ${status.superseded_nodes}</span>
      </div>
      <div class="health-card ${status.pending_queue ? 'warn' : 'ok'}">
        <span class="health-label">대기열</span>
        <span class="health-value">${status.pending_queue}</span>
        <span class="health-sub">컴파일 대기 원본</span>
      </div>
      <div class="health-card ${stale ? 'danger' : expiring ? 'warn' : 'ok'}">
        <span class="health-label">만료 · 만료 예정</span>
        <span class="health-value">${stale + expiring}</span>
        <span class="health-sub">만료 ${stale} · 30일 내 ${expiring}</span>
      </div>
      <div class="health-card ${git.dirty ? 'warn' : 'ok'}">
        <span class="health-label">Git 동기화</span>
        <span class="health-value">${git.is_repo ? (git.dirty ? '변경' : '깨끗') : '없음'}</span>
        <span class="health-sub">${esc(git.branch || '—')} · ${esc(shortId(git.head || ''))}</span>
      </div>
      <div class="health-card">
        <span class="health-label">AI 구독 어댑터</span>
        <span class="health-value" style="font-size:15px">${esc(status.llm_adapter || '—')}</span>
        <span class="health-sub">${esc(status.llm_model || '기본 모델')}</span>
      </div>
    `;
  }

  async function loadStatus() {
    const status = await api('/api/status');
    state.status = status;
    const vaultName = $('#vault-name');
    if (vaultName) vaultName.textContent = status.name || status.vault;
    renderStatusBar(status);
    renderHealth(status);
    renderFailedQueue(status);
    return status;
  }

  /* ------------------------------------------------------------------ */
  /* Knowledge map                                                      */
  /* ------------------------------------------------------------------ */

  function isVisibleNode(node) {
    return node && (node.status === 'active' || node.status === 'conflicting' || (node.status && node.status.state === 'active') || (node.status && node.status.state === 'conflicting'));
  }

  function visibleNodesForTopic(data, slug) {
    return (data.nodes || [])
      .filter((node) => isVisibleNode(node) && (node.topics || []).includes(slug))
      .sort((a, b) => (b.updated_at || 0) - (a.updated_at || 0));
  }

  function svgEl(tag, attrs = {}, text = null) {
    const node = document.createElementNS(SVG_NS, tag);
    for (const [key, value] of Object.entries(attrs)) {
      if (value === null || value === undefined) continue;
      node.setAttribute(key, String(value));
    }
    if (text !== null) node.textContent = text;
    return node;
  }

  function computeTopicPositions(count) {
    const hub = { x: 450, y: 310 };
    const positions = [];
    if (count <= 0) return positions;
    let rings;
    if (count <= 8) {
      rings = [{ count, rx: 305, ry: 205, w: 150, h: 84, offset: 0 }];
    } else if (count <= 12) {
      rings = [{ count, rx: 335, ry: 228, w: 138, h: 80, offset: 0 }];
    } else {
      rings = [
        { count: 10, rx: 338, ry: 230, w: 132, h: 76, offset: 0 },
        { count: count - 10, rx: 175, ry: 105, w: 112, h: 62, offset: Math.PI / 6 },
      ];
    }
    let index = 0;
    for (const ring of rings) {
      for (let i = 0; i < ring.count; i += 1) {
        const angle = -Math.PI / 2 + ring.offset + (i * 2 * Math.PI) / ring.count;
        let cx = hub.x + ring.rx * Math.cos(angle);
        let cy = hub.y + ring.ry * Math.sin(angle);
        cx = Math.min(900 - ring.w / 2 - 8, Math.max(ring.w / 2 + 8, cx));
        cy = Math.min(620 - ring.h / 2 - 8, Math.max(ring.h / 2 + 8, cy));
        positions.push({ cx, cy, w: ring.w, h: ring.h, inner: ring.w < 120, index });
        index += 1;
      }
    }
    return positions;
  }

  function bindMapPanZoom(svg) {
    if (svg.dataset.panZoomBound) return;
    svg.dataset.panZoomBound = 'true';
    let drag = null;
    const apply = () => {
      const view = svg._mapView;
      if (!view) return;
      view.viewport.setAttribute(
        'transform',
        `translate(${view.panX} ${view.panY}) scale(${view.scale})`,
      );
    };
    svg.addEventListener('wheel', (event) => {
      const view = svg._mapView;
      if (!view || !svg._hasTopics) return;
      event.preventDefault();
      const factor = event.deltaY < 0 ? 1.12 : 1 / 1.12;
      view.scale = Math.max(0.6, Math.min(3.2, view.scale * factor));
      apply();
    }, { passive: false });
    svg.addEventListener('pointerdown', (event) => {
      const view = svg._mapView;
      if (!view || !svg._hasTopics || event.button !== 0) return;
      if (event.target && event.target.closest && event.target.closest('.topic-card')) return;
      drag = {
        x: event.clientX,
        y: event.clientY,
        panX: view.panX,
        panY: view.panY,
      };
      svg.setPointerCapture?.(event.pointerId);
      svg.classList.add('dragging');
    });
    svg.addEventListener('pointermove', (event) => {
      if (!drag) return;
      const view = svg._mapView;
      if (!view) return;
      const rect = svg.getBoundingClientRect();
      if (!rect.width || !rect.height) return;
      view.panX = drag.panX + (event.clientX - drag.x) * (900 / rect.width);
      view.panY = drag.panY + (event.clientY - drag.y) * (620 / rect.height);
      apply();
    });
    const endDrag = (event) => {
      if (!drag) return;
      drag = null;
      svg.classList.remove('dragging');
      try {
        svg.releasePointerCapture?.(event.pointerId);
      } catch {
        // pointer capture may already be released
      }
    };
    svg.addEventListener('pointerup', endDrag);
    svg.addEventListener('pointercancel', endDrag);
    svg.addEventListener('dblclick', () => {
      const view = svg._mapView;
      if (!view) return;
      view.scale = 1;
      view.panX = 0;
      view.panY = 0;
      apply();
    });
  }

  function renderClusterMap(svg, data, options = {}) {
    if (!svg) return;
    svg.innerHTML = '';
    const defs = svgEl('defs');
    const gradient = svgEl('linearGradient', { id: 'hubGradient', x1: '0%', y1: '0%', x2: '100%', y2: '100%' });
    gradient.appendChild(svgEl('stop', { offset: '0%', 'stop-color': '#6366f1' }));
    gradient.appendChild(svgEl('stop', { offset: '100%', 'stop-color': '#8b5cf6' }));
    defs.appendChild(gradient);
    const glow = svgEl('filter', { id: 'softGlow', x: '-40%', y: '-40%', width: '180%', height: '180%' });
    glow.appendChild(svgEl('feDropShadow', { dx: 0, dy: 5, stdDeviation: 7, 'flood-color': '#5b5bd6', 'flood-opacity': '0.22' }));
    defs.appendChild(glow);
    const arrow = svgEl('marker', {
      id: 'edgeArrow', viewBox: '0 0 10 10', refX: '8', refY: '5',
      markerWidth: '5', markerHeight: '5', orient: 'auto-start-reverse',
    });
    arrow.appendChild(svgEl('path', { d: 'M 0 0 L 10 5 L 0 10 z', fill: 'var(--border-strong)' }));
    defs.appendChild(arrow);
    svg.appendChild(defs);
    const viewport = svgEl('g', { class: 'map-viewport' });
    svg.appendChild(viewport);
    svg._mapView = { viewport, scale: 1, panX: 0, panY: 0 };
    bindMapPanZoom(svg);
    const canvas = viewport;

    const topics = data.topics || [];
    svg._hasTopics = topics.length > 0;
    const highlightTopics = options.highlightTopics || new Set();
    const usedNodes = options.usedNodes || new Set();
    const readNodes = options.readNodes || new Set();
    const selected = options.selected || null;
    const positions = computeTopicPositions(topics.length);
    const posBySlug = new Map();
    topics.forEach((topic, index) => posBySlug.set(topic.slug, positions[index]));
    const hub = { x: 450, y: 310 };

    if (!topics.length) {
      const hubGroup = svgEl('g', { filter: 'url(#softGlow)' });
      hubGroup.appendChild(svgEl('circle', { cx: hub.x, cy: hub.y, r: 56, fill: 'url(#hubGradient)' }));
      hubGroup.appendChild(svgEl('text', { x: hub.x, y: hub.y - 2, 'text-anchor': 'middle', class: 'hub-label' }, 'MAP'));
      hubGroup.appendChild(svgEl('text', { x: hub.x, y: hub.y + 18, 'text-anchor': 'middle', class: 'hub-sub' }, '0 nodes'));
      canvas.appendChild(hubGroup);
      canvas.appendChild(svgEl('text', { x: hub.x, y: hub.y + 120, class: 'empty-svg-text' }, '아직 지식이 없습니다'));
      canvas.appendChild(svgEl('text', { x: hub.x, y: hub.y + 146, class: 'empty-svg-text' }, '투입 · 컴파일 탭에서 문서를 추가하세요'));
      return;
    }

    // Inter-topic edges.
    for (const edge of data.edges || []) {
      const from = posBySlug.get(edge.from);
      const to = posBySlug.get(edge.to);
      if (!from || !to) continue;
      const midX = (from.cx + to.cx) / 2;
      const midY = (from.cy + to.cy) / 2;
      const pull = 0.68;
      const ctrlX = hub.x + (midX - hub.x) * pull;
      const ctrlY = hub.y + (midY - hub.y) * pull;
      const hot = highlightTopics.has(edge.from) && highlightTopics.has(edge.to);
      const path = svgEl('path', {
        d: `M ${from.cx} ${from.cy} Q ${ctrlX} ${ctrlY} ${to.cx} ${to.cy}`,
        class: `topic-edge ${hot ? 'hot' : ''}`,
        'marker-end': 'url(#edgeArrow)',
      });
      path.appendChild(svgEl('title', {}, `${slugTitle(edge.from)} → ${slugTitle(edge.to)} (${edge.rel}, ×${edge.weight})`));
      canvas.appendChild(path);
    }

    // Spokes from hub to each topic.
    topics.forEach((topic, index) => {
      const pos = positions[index];
      const active = highlightTopics.has(topic.slug);
      const spoke = svgEl('line', {
        x1: hub.x, y1: hub.y, x2: pos.cx, y2: pos.cy,
        class: `spoke ${active ? 'trace-active' : ''}`,
      });
      canvas.appendChild(spoke);
    });

    // Hub.
    const hubGroup = svgEl('g', { filter: 'url(#softGlow)' });
    hubGroup.appendChild(svgEl('circle', { cx: hub.x, cy: hub.y, r: 50, fill: 'url(#hubGradient)' }));
    hubGroup.appendChild(svgEl('text', { x: hub.x, y: hub.y - 2, 'text-anchor': 'middle', class: 'hub-label' }, 'MAP'));
    hubGroup.appendChild(svgEl('text', { x: hub.x, y: hub.y + 16, 'text-anchor': 'middle', class: 'hub-sub' }, `${data.nodes ? data.nodes.length : 0} nodes`));
    canvas.appendChild(hubGroup);

    // Topic cards.
    topics.forEach((topic, index) => {
      const pos = positions[index];
      const x = pos.cx - pos.w / 2;
      const y = pos.cy - pos.h / 2;
      const highlighted = highlightTopics.has(topic.slug);
      const hasConflict = (topic.conflict_count || 0) > 0 || openConflictForTopic(topic.slug);
      const classes = ['topic-card'];
      if (hasConflict) classes.push('has-conflict');
      if (selected === topic.slug) classes.push('selected');
      if (highlighted) classes.push('trace-active');
      if (highlightTopics.size && !highlighted) classes.push('dim');
      const group = svgEl('g', {
        class: classes.join(' '),
        transform: `translate(${x}, ${y})`,
        'data-slug': topic.slug,
        'data-testid': `topic-card-${topic.slug}`,
        tabindex: '0',
        role: 'button',
        'aria-label': `${slugTitle(topic.slug)} 주제, 노드 ${topic.node_count}개`,
      });
      group.appendChild(svgEl('title', {}, `${slugTitle(topic.slug)}\n노드 ${topic.node_count}개 · 모순 ${topic.conflict_count || 0}개\n${topic.summary || ''}`));
      group.appendChild(svgEl('rect', { width: pos.w, height: pos.h, rx: 14, ry: 14 }));
      const title = truncate(slugTitle(topic.slug), pos.inner ? 14 : 18);
      group.appendChild(svgEl('text', { x: 13, y: pos.inner ? 21 : 25, class: 'topic-title', 'font-size': pos.inner ? '12' : '14' }, title));
      const metaText = `노드 ${topic.node_count}${hasConflict ? ` · 모순 ${topic.conflict_count || 1}` : ''}`;
      group.appendChild(svgEl('text', { x: 13, y: pos.inner ? 38 : 45, class: 'topic-meta', 'font-size': pos.inner ? '10' : '11' }, metaText));
      if (!pos.inner) {
        group.appendChild(svgEl('text', { x: 13, y: 63, class: 'topic-meta' }, truncate(fmtRelative(topic.updated_at), 22)));
      }
      if (hasConflict) {
        const badgeX = pos.w - 19;
        const badgeY = 18;
        group.appendChild(svgEl('circle', { cx: badgeX, cy: badgeY, r: 11, class: 'conflict-pill' }));
        group.appendChild(svgEl('text', { x: badgeX, y: badgeY + 4, 'text-anchor': 'middle', class: 'conflict-pill-text' }, topic.conflict_count || 1));
      }
      const topicNodes = visibleNodesForTopic(data, topic.slug);
      const dotY = pos.h - (pos.inner ? 10 : 13);
      const maxDots = pos.inner ? 6 : 7;
      topicNodes.slice(0, maxDots).forEach((node, idx) => {
        const dotClasses = ['node-dot'];
        if (usedNodes.has(node.id)) dotClasses.push('used');
        else if (readNodes.has(node.id)) dotClasses.push('read');
        const circle = svgEl('circle', {
          cx: 16 + idx * (pos.inner ? 10 : 12),
          cy: dotY,
          r: usedNodes.has(node.id) || readNodes.has(node.id) ? 4.2 : 3.2,
          class: dotClasses.join(' '),
        });
        circle.appendChild(svgEl('title', {}, node.title));
        group.appendChild(circle);
      });
      if (topicNodes.length > maxDots) {
        group.appendChild(svgEl('text', { x: 16 + maxDots * (pos.inner ? 10 : 12), y: dotY + 3, class: 'topic-meta', 'font-size': '9' }, `+${topicNodes.length - maxDots}`));
      }
      const activate = () => {
        if (options.onTopicClick) options.onTopicClick(topic.slug);
      };
      group.addEventListener('click', activate);
      group.addEventListener('keydown', (event) => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault();
          activate();
        }
      });
      canvas.appendChild(group);
    });
  }

  function topicConflictCount(slug) {
    if (!state.conflicts) return 0;
    return (state.conflicts.open || []).filter((view) => view.conflict && view.conflict.topic === slug).length;
  }

  function openConflictForTopic(slug) {
    if (state.conflicts) return topicConflictCount(slug) > 0;
    if (!state.map) return false;
    return (state.map.nodes || []).some((node) => node.status === 'conflicting' && (node.topics || []).includes(slug));
  }

  function renderMainMap() {
    const data = state.map;
    if (!data) return;
    renderClusterMap($('#map-svg'), data, {
      selected: state.selectedTopic,
      onTopicClick: (slug) => openTopic(slug),
    });
    $('#map-root-tokens').textContent = `${data.root_tokens || 0} tokens`;
    $('#map-subtitle').textContent = `${data.topics.length}개 주제 · 노드 ${data.nodes.length}개${data.open_conflicts ? ` · 열린 모순 ${data.open_conflicts}건` : ''}`;
  }

  async function loadMap(topic = null, preserveSelection = true) {
    const query = topic ? `?topic=${encodeURIComponent(topic)}` : '';
    const data = await api(`/api/map${query}`);
    state.map = data;
    if (topic) {
      state.selectedTopic = topic;
    } else if (!preserveSelection && !state.selectedTopic) {
      state.selectedTopic = null;
    }
    if (state.selectedTopic && !data.topics.some((t) => t.slug === state.selectedTopic)) {
      state.selectedTopic = null;
    }
    renderMainMap();
    renderReadPanel(data);
    renderAskMap();
    return data;
  }

  async function openTopic(slug) {
    state.selectedTopic = slug;
    try {
      const data = await api(`/api/map?topic=${encodeURIComponent(slug)}`);
      const previous = state.map;
      state.map = data;
      // Preserve root/topics from the latest response (server includes all).
      if (!data.nodes && previous) data.nodes = previous.nodes;
      renderMainMap();
      renderReadPanel(data);
      renderAskMap();
      if (window.innerWidth <= 1120) {
        $('.read-panel')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      }
    } catch (error) {
      toast(error.message, 'error');
    }
  }

  function statusLabel(node) {
    if (!node || !node.status) return '—';
    if (typeof node.status === 'string') return node.status;
    return node.status.state || '—';
  }

  function renderReadPanel(data) {
    const panel = $('#map-read-panel');
    if (!panel) return;
    if (!state.selectedTopic) {
      panel.innerHTML = `
        <div class="empty-state">
          <div class="empty-icon">◎</div>
          <h3>주제를 선택하세요</h3>
          <p>왼쪽 지도에서 주제 카드를 클릭하면 요약, 노드, 출처 읽기 패널이 여기에 열립니다.</p>
        </div>`;
      return;
    }
    const topic = (data.topics || []).find((item) => item.slug === state.selectedTopic);
    if (!topic) {
      panel.innerHTML = `<div class="empty-state"><p>선택한 주제를 찾지 못했습니다.</p></div>`;
      return;
    }
    const nodes = visibleNodesForTopic(data, topic.slug);
    const conflictCount = (topic.conflict_count || 0) || 0;
    const nodeHtml = nodes.map((node) => {
      const citations = (node.citations || [])
        .map((citation) => `<button class="cite-link" type="button" data-source="${esc(citation.source_id)}" data-anchor="${esc(citation.anchor)}">${esc(shortId(citation.source_id))} · ${esc(citation.anchor)}</button>`)
        .join('');
      const statusText = statusLabel(node);
      const backlinks = (data.backlinks || {})[node.id] || [];
      const mentions = (data.unlinked_mentions || {})[node.id] || [];
      const backlinkHtml = backlinks.length
        ? `<div class="relation-row"><span class="muted small">백링크</span>${backlinks
            .map((item) => `<span class="badge">← ${esc(item.title)} · ${esc(item.rel)}</span>`)
            .join('')}</div>`
        : '';
      const mentionHtml = mentions.length
        ? `<div class="relation-row"><span class="muted small">링크 없는 언급</span>${mentions
            .map((item) => `<span class="badge warn">${esc(item.title)}</span>`)
            .join('')}</div>`
        : '';
      return `
        <article class="node-card" data-node-id="${esc(node.id)}">
          <div class="node-card-head">
            <strong>${esc(node.title)}</strong>
            <span class="badge accent">${esc(node.kind || 'node')}</span>
            <span class="badge ${statusText === 'conflicting' ? 'warn' : 'ok'}">${esc(statusText)}</span>
            ${node.valid_until ? `<span class="badge warn">만료 ${esc(node.valid_until)}</span>` : ''}
          </div>
          <p class="node-summary">${esc(node.summary || '')}</p>
          <div class="citation-row">${citations || '<span class="muted small">인용 없음</span>'}</div>
          ${backlinkHtml}
          ${mentionHtml}
          ${node.body ? `<details style="margin-top:8px"><summary class="muted small" style="cursor:pointer">본문 읽기</summary><pre class="map-md" style="margin-top:6px">${esc(node.body)}</pre></details>` : ''}
        </article>`;
    }).join('');
    panel.innerHTML = `
      <div class="read-head">
        <div>
          <span class="eyebrow">Topic cluster</span>
          <h3>${esc(topic.title || slugTitle(topic.slug))}</h3>
        </div>
        <button class="btn ghost small" id="close-read" type="button">닫기</button>
      </div>
      <div class="read-stats">
        <span class="badge accent">노드 ${topic.node_count}</span>
        ${conflictCount ? `<span class="badge warn">열린 모순 ${conflictCount}</span>` : '<span class="badge ok">모순 없음</span>'}
        <span class="meta-pill">갱신 ${esc(fmtTime(topic.updated_at))}</span>
      </div>
      <div class="read-summary">${esc(topic.summary || '요약이 아직 없습니다.')}</div>
      ${data.topic_content ? `<pre class="map-md">${esc(data.topic_content)}</pre>` : ''}
      <div class="node-list">${nodeHtml || '<p class="muted small">이 주제에 표시할 활성 노드가 없습니다.</p>'}</div>
    `;
    $('#close-read')?.addEventListener('click', () => {
      state.selectedTopic = null;
      renderMainMap();
      renderReadPanel(data);
    });
  }

  /* ------------------------------------------------------------------ */
  /* Source slices                                                      */
  /* ------------------------------------------------------------------ */

  function renderSlice(container, slice) {
    const ok = slice.matches_citations === true;
    const mismatch = slice.matches_citations === false;
    container.innerHTML = `
      <div class="source-meta-row">
        <span class="badge accent">source ${esc(shortId(slice.source_id))}</span>
        <span class="badge">anchor ${esc(slice.anchor)}</span>
        ${ok ? '<span class="badge ok">해시 일치</span>' : ''}
        ${mismatch ? '<span class="badge warn">해시 불일치</span>' : ''}
      </div>
      <div class="excerpt-box"><mark>${esc(slice.excerpt || '')}</mark></div>
      <p class="muted small" style="margin-top:9px">source_id ${esc(slice.source_id)} · excerpt_hash ${esc(slice.excerpt_hash)}</p>
    `;
  }

  async function openSourceDrawer(sourceId, anchor) {
    const drawer = $('#source-drawer');
    const body = $('#drawer-body');
    const meta = $('#drawer-meta');
    drawer.classList.remove('hidden');
    drawer.setAttribute('aria-hidden', 'false');
    meta.textContent = `source ${shortId(sourceId)} · ${anchor}`;
    body.innerHTML = '<p class="muted small">원본 발췌를 불러오는 중…</p>';
    try {
      const slice = await api(`/api/sources/${encodeURIComponent(sourceId)}/slice?anchor=${encodeURIComponent(anchor)}`);
      renderSlice(body, slice);
    } catch (error) {
      body.innerHTML = `<div class="error-banner">${esc(error.message)}</div>`;
    }
  }

  function closeSourceDrawer() {
    const drawer = $('#source-drawer');
    drawer.classList.add('hidden');
    drawer.setAttribute('aria-hidden', 'true');
  }

  async function loadAskSourceCitation(nodeId, activeButton) {
    const panelBody = $('#source-panel-body');
    const panelMeta = $('#source-panel-meta');
    let node = (state.map?.nodes || []).find((item) => item.id === nodeId);
    if (!node) {
      try {
        await loadMap();
      } catch (error) {
        toast(error.message, 'error');
        return;
      }
      node = (state.map?.nodes || []).find((item) => item.id === nodeId);
    }
    if (!node || !node.citations || !node.citations.length) {
      toast('이 노드의 출처 인용을 찾지 못했습니다.', 'error');
      return;
    }
    $$('.cite-badge', $('#answer-body')).forEach((badge) => {
      badge.classList.toggle('active', badge === activeButton || badge.dataset.node === nodeId);
    });
    const citation = node.citations[0];
    panelMeta.textContent = `노드 ${shortId(nodeId)} · ${node.title}`;
    panelBody.innerHTML = '<p class="muted small">원본 발췌를 불러오는 중…</p>';
    try {
      const slice = await api(`/api/sources/${encodeURIComponent(citation.source_id)}/slice?anchor=${encodeURIComponent(citation.anchor)}`);
      renderSlice(panelBody, slice);
      if (node.citations.length > 1) {
        const extra = document.createElement('div');
        extra.className = 'citation-row';
        node.citations.forEach((item, index) => {
          const button = document.createElement('button');
          button.type = 'button';
          button.className = 'cite-link';
          button.textContent = `인용 ${index + 1} · ${item.anchor}`;
          button.addEventListener('click', async () => {
            try {
              const nextSlice = await api(`/api/sources/${encodeURIComponent(item.source_id)}/slice?anchor=${encodeURIComponent(item.anchor)}`);
              renderSlice(panelBody, nextSlice);
            } catch (error) {
              toast(error.message, 'error');
            }
          });
          extra.appendChild(button);
        });
        panelBody.appendChild(extra);
      }
      $('#ask-source-panel')?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
    } catch (error) {
      panelBody.innerHTML = `<div class="error-banner">${esc(error.message)}</div>`;
    }
  }

  /* ------------------------------------------------------------------ */
  /* Ingest + SSE                                                       */
  /* ------------------------------------------------------------------ */

  function connectEvents() {
    const pill = $('#sse-pill');
    const source = new EventSource('/api/events');
    state.sse = source;
    source.onopen = () => {
      if (!pill) return;
      pill.textContent = 'SSE 연결됨';
      pill.classList.add('live');
      pill.classList.remove('down');
    };
    source.onerror = () => {
      if (!pill) return;
      pill.textContent = 'SSE 재연결 중…';
      pill.classList.add('down');
    };
    source.onmessage = (event) => {
      let payload;
      try {
        payload = JSON.parse(event.data);
      } catch {
        return;
      }
      handlePipelineEvent(payload);
    };
  }

  function handlePipelineEvent(event) {
    if (!event || typeof event !== 'object') return;
    if (event.type === 'stage' && event.stage) {
      setStage(event.stage, event.status || 'running', event.message || '');
    } else if (event.type === 'complete') {
      if (event.data && typeof event.data === 'object') {
        renderSummary(event.data);
      }
    } else if (event.type === 'error') {
      if (event.stage) setStage(event.stage, 'error', event.message || '오류');
      showIngestError(event.message || '파이프라인 오류');
    }
  }

  function setStage(stage, status, message) {
    const item = $(`.step[data-stage="${stage}"]`);
    if (!item) return;
    item.classList.remove('running', 'done', 'error');
    if (status === 'running' || status === 'done' || status === 'error') {
      item.classList.add(status);
    }
    const msg = $('.step-msg', item);
    if (msg && message) msg.textContent = message;
    const stateEl = $('.step-state', item);
    if (stateEl) {
      stateEl.textContent = status === 'running' ? '◌' : status === 'done' ? '✓' : status === 'error' ? '✕' : '○';
    }
  }

  function resetSteps() {
    $$('.step').forEach((item) => {
      item.classList.remove('running', 'done', 'error');
      const msg = $('.step-msg', item);
      if (msg) msg.textContent = '대기 중';
      const stateEl = $('.step-state', item);
      if (stateEl) stateEl.textContent = '○';
    });
    const label = $('#run-id-label');
    if (label) label.textContent = '';
  }

  function showIngestError(message) {
    const banner = $('#ingest-error');
    if (!banner) return;
    banner.textContent = message;
    banner.classList.remove('hidden');
  }

  function clearIngestError() {
    const banner = $('#ingest-error');
    if (!banner) return;
    banner.textContent = '';
    banner.classList.add('hidden');
  }

  function renderRecentSources(sources) {
    if (!sources || !sources.length) return;
    state.recentSources = [...sources, ...state.recentSources].slice(0, 6);
    const root = $('#recent-sources');
    if (!root) return;
    root.innerHTML = state.recentSources
      .map((source) => `
        <div class="source-item">
          <span><strong>${esc(source.original_name)}</strong></span>
          <span class="muted small">${esc(shortId(source.id))} · ${source.byte_len} bytes</span>
        </div>`)
      .join('');
  }

  function renderSummary(summary) {
    if (!summary) return;
    const card = $('#summary-card');
    if (!card) return;
    card.classList.remove('hidden');
    $('#summary-message').textContent = summary.message || '컴파일 결과';
    const commit = summary.commit || '';
    $('#summary-commit').textContent = commit ? shortId(commit) : '커밋 없음';
    $('#summary-commit').title = commit;
    $('#summary-added').textContent = summary.added ?? 0;
    $('#summary-updated').textContent = summary.updated ?? 0;
    $('#summary-superseded').textContent = summary.superseded ?? 0;
    $('#summary-conflicts').textContent = summary.conflicts ?? 0;
    $('#summary-pending').textContent = `배치 ${summary.batches ?? 0}개 · 남은 대기열 ${summary.remaining_pending ?? 0}개${summary.rate_limited ? ' · 한도 대기' : ''}`;
    const revert = $('#revert-button');
    if (revert) revert.disabled = !commit;
  }

  function newRunId() {
    return `ui-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  }

  function setCompiling(active) {
    state.compiling = active;
    const cancel = $('#compile-cancel');
    if (cancel) {
      cancel.classList.toggle('hidden', !active);
      cancel.disabled = false;
      cancel.textContent = '컴파일 취소';
    }
    const compileBtn = $('#compile-now');
    if (compileBtn) compileBtn.disabled = active;
  }

  async function cancelCompile() {
    if (!state.runId) return;
    const button = $('#compile-cancel');
    if (button) {
      button.disabled = true;
      button.textContent = '취소 중…';
    }
    try {
      const result = await api('/api/compile/cancel', {
        method: 'POST',
        body: { run_id: state.runId },
      });
      toast(result.cancelled ? '컴파일 취소를 요청했습니다.' : '실행 중인 컴파일이 없습니다.');
    } catch (error) {
      toast(error.message, 'error');
      if (button) button.disabled = false;
    }
  }

  async function compileNow(runId) {
    clearIngestError();
    const activeRunId = runId || newRunId();
    state.runId = activeRunId;
    const label = $('#run-id-label');
    if (label) label.textContent = activeRunId;
    setCompiling(true);
    try {
      const response = await api('/api/compile', {
        method: 'POST',
        body: { run_id: activeRunId },
      });
      state.runId = response.run_id || activeRunId;
      if (label) label.textContent = state.runId || '';
      const summary = response.summary || {};
      const batches = response.batches || [];
      const compiled = response.compiled_sources || [];
      const errors = summary.errors || [];
      const cancelled = response.cancelled || summary.cancelled;
      if (cancelled) {
        setStage(2, 'error', '컴파일이 취소되었습니다.');
        setStage(3, 'error', '커밋 게이트 검증 중단');
        setStage(
          4,
          summary.commit ? 'done' : 'error',
          summary.commit ? `커밋 ${shortId(summary.commit)}` : '커밋 없음'
        );
        showIngestError('컴파일이 취소되었습니다.');
      } else if (errors.length) {
        const message = errors.join('\n');
        setStage(2, 'error', errors[0]);
        setStage(3, 'error', errors[0]);
        setStage(
          4,
          summary.commit ? 'done' : 'error',
          summary.commit ? `커밋 ${shortId(summary.commit)}` : (summary.message || '커밋 없음')
        );
        showIngestError(message);
      } else {
        setStage(2, 'done', `${batches.length}개 배치 · 원본 ${compiled.length}개`);
        setStage(3, 'done', `노드 ${summary.added ?? 0} 추가 · ${summary.superseded ?? 0} 대체 · 모순 ${summary.conflicts ?? 0}`);
        const ok = !response.rate_limited;
        setStage(4, ok ? 'done' : 'error', summary.commit ? `커밋 ${shortId(summary.commit)}` : (summary.message || '커밋 없음'));
      }
      renderSummary(summary);
      await Promise.allSettled([loadStatus(), loadMap(state.selectedTopic || null)]);
      if ((summary.conflicts || 0) > 0 || state.tab === 'review') {
        loadConflicts().catch(() => {});
      }
      return response;
    } catch (error) {
      setStage(2, 'error', error.message);
      showIngestError(error.message);
      toast(error.message, 'error');
      return null;
    } finally {
      setCompiling(false);
    }
  }

  async function runIngest(body) {
    clearIngestError();
    resetSteps();
    $('#summary-card')?.classList.add('hidden');
    try {
      const response = await api('/api/ingest', { method: 'POST', body });
      state.runId = response.run_id;
      const label = $('#run-id-label');
      if (label) label.textContent = response.run_id;
      const names = (response.sources || []).map((source) => source.original_name).join(', ');
      setStage(1, 'done', `원본 ${response.sources.length}건 저장 · ${names}`);
      renderRecentSources(response.sources);
      await compileNow(response.run_id);
    } catch (error) {
      showIngestError(error.message);
      toast(error.message, 'error');
    }
  }

  async function ingestFiles(fileList) {
    const files = Array.from(fileList || []);
    if (!files.length) return;
    const form = new FormData();
    files.forEach((file) => form.append('file', file, file.name));
    await runIngest(form);
  }

  async function submitPaste() {
    const text = $('#paste-text').value;
    if (!text.trim()) {
      toast('붙여넣을 텍스트를 입력하세요.', 'error');
      return;
    }
    const name = ($('#paste-name').value || '').trim() || 'pasted.txt';
    await runIngest({ text, name });
    $('#paste-text').value = '';
  }

  async function submitUrl() {
    const url = ($('#url-input').value || '').trim();
    if (!/^https?:\/\//i.test(url)) {
      toast('http:// 또는 https:// URL을 입력하세요.', 'error');
      return;
    }
    await runIngest({ url });
    $('#url-input').value = '';
  }

  async function manualCompile() {
    clearIngestError();
    resetSteps();
    setStage(1, 'done', '기존 대기 원본 사용');
    await compileNow(state.runId || null);
  }

  async function revertLastBatch() {
    const button = $('#revert-button');
    if (button) button.disabled = true;
    try {
      const report = await api('/api/revert', { method: 'POST', body: {} });
      toast(`되돌림 완료 · ${shortId(report.revert_commit)} (원래 커밋 ${shortId(report.reverted_commit)})`);
      await Promise.allSettled([loadStatus(), loadMap(state.selectedTopic || null), loadConflicts()]);
    } catch (error) {
      toast(error.message, 'error');
    } finally {
      if (button) button.disabled = false;
    }
  }

  /* ------------------------------------------------------------------ */
  /* Ask                                                                */
  /* ------------------------------------------------------------------ */

  function renderMarkdown(markdown) {
    const lines = String(markdown || '').replace(/\r\n/g, '\n').split('\n');
    const html = [];
    let inList = false;
    let inCode = false;
    let codeLines = [];

    const closeList = () => {
      if (inList) {
        html.push('</ul>');
        inList = false;
      }
    };

    const inline = (text) => {
      let value = esc(text);
      value = value.replace(/`([^`]+)`/g, '<code>$1</code>');
      value = value.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
      value = value.replace(/\[(\d+):([0-9A-HJKMNP-TV-Z]{26})\]/g, (match, index, nodeId) => {
        return `<button class="cite-badge" type="button" data-node="${nodeId}" data-index="${index}" title="노드 ${nodeId}">[${index}:${nodeId.slice(0, 6)}]</button>`;
      });
      value = value.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>');
      return value;
    };

    for (const line of lines) {
      if (/^\s*```/.test(line)) {
        closeList();
        if (inCode) {
          html.push(`<pre><code>${esc(codeLines.join('\n'))}</code></pre>`);
          codeLines = [];
          inCode = false;
        } else {
          inCode = true;
        }
        continue;
      }
      if (inCode) {
        codeLines.push(line);
        continue;
      }
      if (/^\s*$/.test(line)) {
        closeList();
        continue;
      }
      const heading = line.match(/^(#{1,3})\s+(.*)$/);
      if (heading) {
        closeList();
        const level = heading[1].length;
        html.push(`<h${level}>${inline(heading[2])}</h${level}>`);
        continue;
      }
      const bullet = line.match(/^\s*[-*]\s+(.*)$/);
      if (bullet) {
        if (!inList) {
          html.push('<ul>');
          inList = true;
        }
        html.push(`<li>${inline(bullet[1])}</li>`);
        continue;
      }
      const numbered = line.match(/^\s*\d+\.\s+(.*)$/);
      if (numbered) {
        closeList();
        html.push(`<p>${inline(numbered[1])}</p>`);
        continue;
      }
      const quote = line.match(/^>\s?(.*)$/);
      if (quote) {
        closeList();
        html.push(`<blockquote>${inline(quote[1])}</blockquote>`);
        continue;
      }
      closeList();
      html.push(`<p>${inline(line)}</p>`);
    }
    if (inCode) html.push(`<pre><code>${esc(codeLines.join('\n'))}</code></pre>`);
    return html.join('');
  }

  function traceHighlightSets(result) {
    const trace = (result && result.trace) || {};
    const used = new Set((result && result.used_nodes) || trace.used_nodes || []);
    const read = new Set(trace.read_nodes || []);
    const highlightTopics = new Set();
    for (const slug of trace.selected_maps || []) highlightTopics.add(slug);
    for (const node of state.map?.nodes || []) {
      if (used.has(node.id) || read.has(node.id)) {
        for (const slug of node.topics || []) highlightTopics.add(slug);
      }
    }
    const allTopics = state.map?.topics || [];
    if (!highlightTopics.size && allTopics.length === 1 && (used.size || read.size)) {
      highlightTopics.add(allTopics[0].slug);
    }
    return { trace, used, read, highlightTopics };
  }

  function renderAskMap() {
    const svg = $('#ask-map-svg');
    if (!svg || !state.map) return;
    const result = state.lastAsk;
    const sets = traceHighlightSets(result);
    renderClusterMap(svg, state.map, {
      highlightTopics: sets.highlightTopics,
      usedNodes: sets.used,
      readNodes: sets.read,
    });
    const summary = $('#trace-summary');
    const chips = $('#trace-chips');
    if (!result) {
      if (summary) summary.textContent = '질문을 실행하면 경로가 강조됩니다.';
      if (chips) chips.innerHTML = '';
      return;
    }
    if (summary) {
      summary.textContent = `${sets.trace.read_nodes?.length || 0}개 노드 읽음 · ${sets.used.size}개 인용`;
    }
    if (chips) {
      const parts = [];
      for (const query of sets.trace.search_queries || []) {
        parts.push(`<span class="trace-chip">검색 “${esc(query)}”</span>`);
      }
      for (const topic of sets.highlightTopics) {
        parts.push(`<span class="trace-chip accent">주제 ${esc(slugTitle(topic))}</span>`);
      }
      for (const section of (sets.trace.matched_sections || []).slice(0, 3)) {
        parts.push(`<span class="trace-chip">섹션 ${esc(section)}</span>`);
      }
      const readCount = sets.trace.read_nodes?.length || 0;
      const candidateCount = sets.trace.candidate_nodes?.length || 0;
      parts.push(`<span class="trace-chip">후보 ${candidateCount} → 읽음 ${readCount} → 인용 ${sets.used.size}</span>`);
      if (sets.trace.route_ai_used) parts.push('<span class="trace-chip accent">AI 경로 선택</span>');
      chips.innerHTML = parts.join('');
    }
  }

  function claimReasonLabel(reason) {
    if (!reason) return '검증 실패';
    if (reason.includes('no read node citation')) return '읽은 노드 인용 없음';
    if (reason.includes('no lexical overlap')) return '인용한 노드 근거와 어휘 겹침 없음';
    if (reason.includes('hash') || reason.includes('excerpt')) return '인용한 원문 발췌 해시 불일치';
    const semantic = reason.match(/^semantic (supported|contradicted|unclear):?\s*(.*)$/);
    if (semantic) {
      const label = semantic[1] === 'contradicted' ? '모순' : semantic[1] === 'unclear' ? '근거 불충분' : '지지됨';
      return `의미 검증 ${label}: ${semantic[2] || semantic[1]}`;
    }
    return reason;
  }

  function renderAnswer(result) {
    const empty = $('#ask-empty');
    const card = $('#answer-card');
    empty?.classList.add('hidden');
    card?.classList.remove('hidden');
    const body = $('#answer-body');
    body.innerHTML = renderMarkdown(result.answer_markdown || '');
    const verification = result.verification || [];
    const failedClaims = verification.filter((check) => !check.verified);
    const semanticChecks = verification.filter((check) => check.semantic_verified === true || check.semantic_verified === false);
    const note = $('#answer-model-note');
    if (note) {
      const base = result.error
        ? `AI 오류 · ${result.error}`
        : result.trace?.answer_ai_used
          ? semanticChecks.length
            ? 'AI 종합 · 문장·의미 검증'
            : 'AI 종합 · 문장 인용 검증'
          : '저장된 근거 요약';
      note.textContent = verification.length
        ? `${base} ${verification.length - failedClaims.length}/${verification.length}`
        : base;
    }
    const claimBanner = $('#claim-check');
    const claimList = $('#claim-list');
    if (claimBanner && claimList) {
      if (failedClaims.length) {
        claimBanner.classList.remove('hidden');
        claimList.innerHTML = failedClaims
          .map((check) => `<li>${esc(check.sentence)} <span class="muted small">(${esc(claimReasonLabel(check.reason))})</span></li>`)
          .join('');
      } else {
        claimBanner.classList.add('hidden');
        claimList.innerHTML = '';
      }
    }
    const gaps = result.gaps || [];
    const banner = $('#gaps-banner');
    const list = $('#gaps-list');
    if (banner && list) {
      if (gaps.length) {
        banner.classList.remove('hidden');
        list.innerHTML = gaps.map((gap) => `<li>${esc(gap)}</li>`).join('');
      } else {
        banner.classList.add('hidden');
        list.innerHTML = '';
      }
    }
    const used = result.used_nodes || [];
    const usedRoot = $('#used-nodes');
    if (usedRoot) {
      usedRoot.innerHTML = used
        .map((id) => {
          const node = (state.map?.nodes || []).find((item) => item.id === id);
          return `<span class="trace-chip accent" title="${esc(id)}">${esc(shortId(id))}${node ? ` · ${esc(node.title)}` : ''}</span>`;
        })
        .join('');
    }
  }

  async function submitAsk() {
    const input = $('#ask-input');
    const question = input.value.trim();
    if (!question) {
      toast('질문을 입력하세요.', 'error');
      return;
    }
    const button = $('#ask-submit');
    const errorBox = $('#ask-error');
    errorBox?.classList.add('hidden');
    if (button) button.disabled = true;
    try {
      if (!state.map) await loadMap();
      const result = await api('/api/ask', { method: 'POST', body: { question } });
      state.lastAsk = result;
      renderAnswer(result);
      renderAskMap();
      const panelBody = $('#source-panel-body');
      const panelMeta = $('#source-panel-meta');
      if (panelBody) panelBody.innerHTML = '<div class="empty-state small"><p>답변의 인용 배지를 클릭하면 원본 발췌가 여기에 하이라이트됩니다.</p></div>';
      if (panelMeta) panelMeta.textContent = '인용 배지를 선택하세요';
    } catch (error) {
      if (errorBox) {
        errorBox.textContent = error.message;
        errorBox.classList.remove('hidden');
      }
      toast(error.message, 'error');
    } finally {
      if (button) button.disabled = false;
    }
  }

  /* ------------------------------------------------------------------ */
  /* Review & Health                                                    */
  /* ------------------------------------------------------------------ */

  function renderFailedQueue(status) {
    const root = $('#failed-queue-list');
    const count = $('#failed-queue-count');
    if (!root) return;
    const failed = (status && status.failed_queue) || [];
    if (count) {
      count.textContent = String(failed.length);
      count.classList.toggle('has-open', failed.length > 0);
    }
    if (!failed.length) {
      root.innerHTML = '';
      return;
    }
    root.innerHTML = failed
      .map((entry) => `
        <div class="panel failed-queue-item" data-source-id="${esc(entry.source_id)}" data-testid="failed-queue-item">
          <div class="failed-queue-head">
            <span><strong>${esc(shortId(entry.source_id))}</strong></span>
            <span class="muted small">시도 ${entry.attempts}회 · ${esc(fmtRelative(entry.enqueued_at))}</span>
          </div>
          <p class="failed-queue-error">${esc(entry.last_error || '알 수 없는 오류')}</p>
          <div class="actions">
            <button class="btn small" data-queue-action="retry" type="button">다시 시도</button>
            <button class="btn ghost small" data-queue-action="discard" type="button">건너뛰기</button>
          </div>
        </div>`)
      .join('');
  }

  async function handleQueueAction(action, sourceId, button) {
    if (!sourceId) return;
    if (button) button.disabled = true;
    try {
      if (action === 'retry') {
        const report = await api('/api/queue/retry', {
          method: 'POST',
          body: { source_id: sourceId },
        });
        if (!report.affected || !report.affected.length) {
          toast('다시 시도할 실패 항목이 없습니다.', 'error');
          return;
        }
        const response = await compileNow(newRunId());
        if (response) {
          toast(response.summary?.message || '재시도 컴파일을 마쳤습니다.');
        } else {
          await loadStatus();
        }
      } else {
        const report = await api('/api/queue/discard', {
          method: 'POST',
          body: { source_id: sourceId },
        });
        toast(`큐에서 제거했습니다 (${report.affected?.length || 0}건)`);
        await Promise.allSettled([loadStatus(), loadMap(state.selectedTopic || null)]);
      }
    } catch (error) {
      toast(error.message, 'error');
    } finally {
      if (button) button.disabled = false;
    }
  }

  async function loadConflicts() {
    const data = await api('/api/conflicts');
    state.conflicts = data;
    renderConflicts(data);
    renderMainMap();
    if (state.lastAsk) renderAskMap();
    return data;
  }

  function renderConflicts(data) {
    const open = data.open || [];
    const resolved = data.resolved || [];
    const count = $('#open-conflict-count');
    if (count) {
      count.textContent = String(open.length);
      count.classList.toggle('has-open', open.length > 0);
    }
    const list = $('#conflicts-list');
    if (list) {
      if (!open.length) {
        list.innerHTML = `
          <div class="panel empty-state">
            <div class="empty-icon">✓</div>
            <h3>열린 모순이 없습니다</h3>
            <p>모든 모순이 해소되었거나 아직 모순이 발견되지 않았습니다.</p>
          </div>`;
      } else {
        list.innerHTML = open.map((view) => renderConflictCard(view, data.claims || {})).join('');
      }
    }
    const resolvedRoot = $('#resolved-section');
    if (resolvedRoot) {
      if (!resolved.length) {
        resolvedRoot.innerHTML = '';
      } else {
        resolvedRoot.innerHTML = `<h3>해소된 모순 ${resolved.length}</h3>${resolved
          .map((view) => {
            const conflict = view.conflict || {};
            const choice = view.resolution?.choice || 'resolved';
            const condition = view.resolution?.condition ? ` · 조건: ${esc(view.resolution.condition)}` : '';
            return `<div class="resolved-item"><span><strong>${esc(slugTitle(conflict.topic))}</strong> · ${esc(shortId(conflict.id))}</span><span class="badge ok">${esc(choice)}${condition}</span></div>`;
          })
          .join('')}`;
      }
    }
  }

  function renderClaim(conflict, side, detail) {
    const node = detail?.node || null;
    const excerpts = detail?.excerpts || [];
    const nodeId = side === 'a' ? conflict.claim_a : conflict.claim_b;
    const excerptHtml = excerpts.length
      ? excerpts
          .map((item) => `
            <div class="claim-excerpt">${item.excerpt ? `<mark>${esc(item.excerpt)}</mark>` : '<span class="muted">발췌를 불러올 수 없음</span>'}</div>
            <div class="claim-meta">
              <span class="badge">${esc(shortId(item.source_id))}</span>
              <span class="badge">${esc(item.anchor)}</span>
              ${item.matches_citations === true ? '<span class="badge ok">해시 일치</span>' : ''}
              ${item.matches_citations === false ? '<span class="badge warn">해시 불일치</span>' : ''}
            </div>`)
          .join('')
      : '<div class="claim-excerpt"><span class="muted">인용 발췌 없음</span></div>';
    return `
      <div class="claim ${side}">
        <div class="claim-label">${side === 'a' ? 'CLAIM A' : 'CLAIM B'} · ${esc(shortId(nodeId))}</div>
        <h5>${esc(node?.title || nodeId)}</h5>
        <p class="claim-summary">${esc(node?.summary || '노드 요약을 찾지 못했습니다.')}</p>
        ${excerptHtml}
      </div>`;
  }

  function renderConflictCard(view, claims) {
    const conflict = view.conflict || {};
    const id = conflict.id;
    const a = claims[conflict.claim_a];
    const b = claims[conflict.claim_b];
    return `
      <article class="conflict-card" data-testid="conflict-card" data-id="${esc(id)}">
        <div class="conflict-head">
          <h4>${esc(slugTitle(conflict.topic))} <span class="muted small">· ${esc(shortId(id))}</span></h4>
          <span class="conflict-reason">${esc(conflict.reason || '')}</span>
        </div>
        <div class="claim-grid">
          ${renderClaim(conflict, 'a', a)}
          ${renderClaim(conflict, 'b', b)}
        </div>
        <div class="resolve-row">
          <button class="btn adopt-a" type="button" data-testid="resolve-adopt-a" data-choice="adopt-a" data-id="${esc(id)}">A 채택</button>
          <button class="btn adopt-b" type="button" data-testid="resolve-adopt-b" data-choice="adopt-b" data-id="${esc(id)}">B 채택</button>
          <input class="condition-input" type="text" placeholder="조건부 공존 조건 (선택)" data-condition-for="${esc(id)}">
          <button class="btn coexist" type="button" data-testid="resolve-coexist" data-choice="coexist" data-id="${esc(id)}">조건부 공존</button>
        </div>
      </article>`;
  }

  async function resolveConflict(conflictId, choice, condition, button) {
    const card = button?.closest('.conflict-card');
    if (card) {
      $$('button', card).forEach((item) => { item.disabled = true; });
    }
    try {
      const result = await api(`/api/conflicts/${encodeURIComponent(conflictId)}/resolve`, {
        method: 'POST',
        body: { choice, condition: condition || null },
      });
      const commit = result.commit ? ` · 커밋 ${shortId(result.commit)}` : '';
      toast(`모순 해소됨 (${choice})${commit}`);
      await loadConflicts();
      await Promise.allSettled([loadStatus(), loadMap(state.selectedTopic || null)]);
    } catch (error) {
      toast(error.message, 'error');
      if (card) {
        $$('button', card).forEach((item) => { item.disabled = false; });
      }
    }
  }

  async function recoverVault() {
    try {
      const report = await api('/api/recover', { method: 'POST', body: {} });
      if (report.recovered) {
        toast(`미커밋 변경을 복구 커밋 ${shortId(report.commit)}로 마무리했습니다.`);
      } else {
        toast('복구할 컴파일 변경이 없습니다.');
      }
      await Promise.allSettled([loadStatus(), loadMap(state.selectedTopic || null)]);
    } catch (error) {
      toast(error.message, 'error');
    }
  }

  async function syncVault() {
    const button = $('#sync-button');
    if (button) button.disabled = true;
    try {
      const report = await api('/api/sync', { method: 'POST', body: {} });
      toast(`Git 동기화 ${report.outcome} · branch ${report.branch} · pushed=${report.pushed}`);
      await Promise.allSettled([loadStatus(), loadMap(state.selectedTopic || null)]);
    } catch (error) {
      toast(error.message, 'error');
    } finally {
      if (button) button.disabled = false;
    }
  }

  async function loadSetup() {
    const data = await api('/api/setup');
    const llm = data.llm || {};
    const ingest = data.ingest || {};
    $('#setup-adapter').value = llm.primary_adapter || 'pi';
    $('#setup-provider').value = llm.provider || '';
    $('#setup-model').value = llm.model || '';
    $('#setup-pi-profile').value = llm.pi_profile || 'isolated';
    $('#setup-fallback').value = llm.fallback_adapter || '';
    $('#setup-language').value = data.default_language || 'ko';
    $('#setup-converter').value = ingest.doc_converter || '';
    return data;
  }

  async function openSetupModal() {
    const modal = $('#setup-modal');
    if (!modal) return;
    modal.classList.remove('hidden');
    modal.setAttribute('aria-hidden', 'false');
    try {
      await loadSetup();
      $('#setup-hint').textContent = '';
    } catch (error) {
      $('#setup-hint').textContent = error.message;
    }
  }

  function closeSetupModal() {
    const modal = $('#setup-modal');
    if (!modal) return;
    modal.classList.add('hidden');
    modal.setAttribute('aria-hidden', 'true');
    sessionStorage.setItem('cairn-setup-dismissed', '1');
  }

  async function saveSetup() {
    const button = $('#setup-save');
    if (button) button.disabled = true;
    try {
      const payload = {
        primary_adapter: $('#setup-adapter').value,
        provider: $('#setup-provider').value,
        model: $('#setup-model').value,
        pi_profile: $('#setup-pi-profile').value,
        fallback_adapter: $('#setup-fallback').value,
        doc_converter: $('#setup-converter').value,
        default_language: $('#setup-language').value,
      };
      const result = await api('/api/setup', { method: 'POST', body: payload });
      $('#setup-hint').textContent = result.message || '설정을 저장했습니다. 앱을 다시 시작해야 적용됩니다.';
      toast('설정을 저장했습니다. 앱을 다시 시작하면 적용됩니다.');
    } catch (error) {
      $('#setup-hint').textContent = error.message;
      toast(error.message, 'error');
    } finally {
      if (button) button.disabled = false;
    }
  }

  /* ------------------------------------------------------------------ */
  /* Event wiring                                                       */
  /* ------------------------------------------------------------------ */

  function bindEvents() {
    $('#setup-open')?.addEventListener('click', openSetupModal);
    $('#setup-close')?.addEventListener('click', closeSetupModal);
    $('#setup-save')?.addEventListener('click', saveSetup);
    $('#setup-modal')?.addEventListener('click', (event) => {
      if (event.target === $('#setup-modal')) closeSetupModal();
    });
    $$('.tab').forEach((button) => {
      button.addEventListener('click', () => switchTab(button.dataset.tab));
    });

    $('#map-refresh')?.addEventListener('click', async () => {
      try {
        await loadMap(state.selectedTopic || null);
        await loadStatus();
        toast('지도를 새로고침했습니다.');
      } catch (error) {
        toast(error.message, 'error');
      }
    });

    // Map reading panel citation links.
    $('#map-read-panel')?.addEventListener('click', (event) => {
      const link = event.target.closest('.cite-link');
      if (!link) return;
      openSourceDrawer(link.dataset.source, link.dataset.anchor);
    });
    $('#drawer-close')?.addEventListener('click', closeSourceDrawer);
    $('#source-drawer')?.addEventListener('click', (event) => {
      if (event.target === $('#source-drawer')) closeSourceDrawer();
    });
    document.addEventListener('keydown', (event) => {
      if (event.key === 'Escape') closeSourceDrawer();
    });

    // Ingest controls.
    const dropzone = $('#dropzone');
    const fileInput = $('#file-input');
    dropzone?.addEventListener('click', () => fileInput?.click());
    dropzone?.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        fileInput?.click();
      }
    });
    dropzone?.addEventListener('dragover', (event) => {
      event.preventDefault();
      dropzone.classList.add('dragover');
    });
    dropzone?.addEventListener('dragleave', () => dropzone.classList.remove('dragover'));
    dropzone?.addEventListener('drop', async (event) => {
      event.preventDefault();
      dropzone.classList.remove('dragover');
      await ingestFiles(event.dataTransfer?.files);
    });
    fileInput?.addEventListener('change', async () => {
      await ingestFiles(fileInput.files);
      fileInput.value = '';
    });
    $('#paste-submit')?.addEventListener('click', submitPaste);
    $('#url-submit')?.addEventListener('click', submitUrl);
    $('#compile-now')?.addEventListener('click', manualCompile);
    $('#compile-cancel')?.addEventListener('click', cancelCompile);
    $('#revert-button')?.addEventListener('click', revertLastBatch);

    // Ask controls.
    $('#ask-submit')?.addEventListener('click', submitAsk);
    $('#ask-input')?.addEventListener('keydown', (event) => {
      if ((event.metaKey || event.ctrlKey) && event.key === 'Enter') {
        event.preventDefault();
        submitAsk();
      }
    });
    $('#answer-body')?.addEventListener('click', (event) => {
      const badge = event.target.closest('.cite-badge');
      if (badge) loadAskSourceCitation(badge.dataset.node, badge);
    });

    // Review controls.
    $('#review-refresh')?.addEventListener('click', async () => {
      try {
        await Promise.allSettled([loadConflicts(), loadStatus(), loadMap(state.selectedTopic || null)]);
        toast('검토 화면을 새로고침했습니다.');
      } catch (error) {
        toast(error.message, 'error');
      }
    });
    $('#sync-button')?.addEventListener('click', syncVault);
    $('#recover-button')?.addEventListener('click', recoverVault);
    $('#failed-queue-list')?.addEventListener('click', (event) => {
      const button = event.target.closest('button[data-queue-action]');
      if (!button) return;
      const item = button.closest('[data-source-id]');
      handleQueueAction(button.dataset.queueAction, item?.dataset.sourceId, button);
    });
    $('#conflicts-list')?.addEventListener('click', (event) => {
      const button = event.target.closest('button[data-choice]');
      if (!button) return;
      const card = button.closest('.conflict-card');
      const conditionInput = card ? $('.condition-input', card) : null;
      const condition = conditionInput ? conditionInput.value.trim() : '';
      resolveConflict(button.dataset.id, button.dataset.choice, condition, button);
    });
  }

  async function init() {
    try {
      await establishSession();
    } catch (error) {
      toast(error.message, 'error');
    }
    bindEvents();
    connectEvents();
    const hash = location.hash.replace('#', '');
    switchTab(['map', 'ingest', 'ask', 'review'].includes(hash) ? hash : 'map', false);
    try {
      await Promise.all([loadStatus(), loadMap()]);
      if (state.tab === 'review') await loadConflicts();
    } catch (error) {
      toast(error.message, 'error');
    }
    try {
      const setup = await loadSetup();
      if (setup.first_run && !sessionStorage.getItem('cairn-setup-dismissed')) {
        await openSetupModal();
      }
    } catch {
      // Setup is optional guidance; server auth/errors are already visible elsewhere.
    }
    setInterval(() => {
      if (!document.hidden) {
        loadStatus().catch(() => {});
      }
    }, 20000);
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
