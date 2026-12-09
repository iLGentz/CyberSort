(() => {
  const tauri = window.__TAURI__;
  const invoke = tauri?.core?.invoke;
  const listen = tauri?.event?.listen;
  const dialogOpen = tauri?.dialog?.open;

  const DEFAULT_TAB_ORDER = ['dashboard', 'dedup', 'logs', 'categories', 'settings'];
  const TAB_ORDER_STORAGE_KEY = 'cybersort_tab_order_v1';
  const TAB_LABELS = {
    dashboard: 'Smistamento',
    dedup: 'Duplicati',
    logs: 'Risultati & Log',
    categories: 'Categorie',
    settings: 'Impostazioni',
  };

  let config = null;
  let profiles = [];
  let selectedCatIndex = 0;
  let catSearchQuery = '';
  let isCreatingApiPreset = false;
  let isRunning = false;
  let logFilter = 'all';
  let logs = [];
  let nextLogId = 1;
  const expandedLogIds = new Set();
  let historyRuns = [];
  let activeRunHistoryId = null;
  const expandedHistoryIds = new Set();
  const expandedHistoryItemIds = new Set();
  let reviewItems = [];
  let reviewSelections = new Map();
  let reviewObserver = null;
  let reviewGen = 0;
  let dashboardReviewVisible = false;
  let dedupRunning = false;
  let dedupReport = null;
  const DEDUP_THUMB_SIZE = 420;
  const dedupThumbKey = (p) => `dedup420::${p}`;
  let dedupIncludeSubfolders = true;
  let dedupUseAi = true;
  let dedupExactChecks = new Set();
  let dedupClusterKeepers = new Map();
  let dedupClusterMoves = new Set();
  let dedupExcludedClusters = new Set();
  let dedupExcludedExactGroups = new Set();
  let dedupPairChoices = new Map();
  let dedupObserver = null;
  let dedupGen = 0;
  const SORT_AVG_SEC_KEY = 'cybersort_sort_avg_sec_v1';
  const DEDUP_RATES_KEY = 'cybersort_dedup_rates_v1';

  let dedupRunStartMs = null;
  let dedupElapsedTimer = null;
  let lastDedupScan = null;
  let dedupPreRunEstMs = 0;
  let dedupCurrentStage = 0;
  let dedupStage3StartMs = null;
  let dedupStage3Current = 0;
  let dedupStage3Total = 0;
  let sessionCounts = {};
  let photoEaseTimer = null;
  let currentPhotoPct = 0;
  let runStartMs = null;
  let elapsedTimer = null;
  let lastSortValidCount = 0;
  let sortRunTotal = 0;
  let sortRunDone = 0;

  const thumbCache = new Map();
  let fbRoots = [];
  const fbState = {
    open: false,
    target: null,
    currentPath: '',
    parentPath: null,
    generation: 0,
    observer: null,
    queue: [],
    activeLoads: 0,
  };

  function stopPhotoEase() {
    if (photoEaseTimer) {
      clearInterval(photoEaseTimer);
      photoEaseTimer = null;
    }
  }

  function formatElapsed(ms) {
    const totalTenths = Math.max(0, Math.floor(ms / 100));
    const tenths = totalTenths % 10;
    const totalSecs = Math.floor(totalTenths / 10);
    const secs = totalSecs % 60;
    const totalMins = Math.floor(totalSecs / 60);
    const mins = totalMins % 60;
    const hours = Math.floor(totalMins / 60);
    const pad2 = (n) => String(n).padStart(2, '0');
    if (hours > 0) {
      return `${pad2(hours)}:${pad2(mins)}:${pad2(secs)}`;
    }
    return `${pad2(mins)}:${pad2(secs)}.${tenths}`;
  }

  function formatEtaDuration(totalSecs) {
    if (!Number.isFinite(totalSecs) || totalSecs <= 0) return '0s';
    if (totalSecs < 1) return '< 1s';
    const rounded = Math.round(totalSecs);
    if (rounded < 60) return `~${rounded}s`;
    const mins = Math.floor(rounded / 60);
    const secs = rounded % 60;
    if (mins < 60) return secs > 0 ? `~${mins}m ${secs}s` : `~${mins}m`;
    const hours = Math.floor(mins / 60);
    const remMins = mins % 60;
    return remMins > 0 ? `~${hours}h ${remMins}m` : `~${hours}h`;
  }

  function loadSortAvgSec() {
    try {
      const val = Number(localStorage.getItem(SORT_AVG_SEC_KEY));
      if (Number.isFinite(val) && val >= 0.15 && val <= 30) return val;
    } catch (_) {
      // Ignore storage errors
    }
    return 1.8;
  }

  function saveSortAvgSec(sec) {
    if (!Number.isFinite(sec) || sec <= 0) return;
    const clamped = Math.max(0.15, Math.min(30, sec));
    try {
      localStorage.setItem(SORT_AVG_SEC_KEY, String(Number(clamped.toFixed(3))));
    } catch (_) {
      // Ignore storage errors
    }
  }

  function loadDedupRates() {
    const defaults = { hashSecPerUncached: 0.16, aiSecPerPair: 1.6 };
    try {
      const raw = localStorage.getItem(DEDUP_RATES_KEY);
      if (!raw) return defaults;
      const parsed = JSON.parse(raw);
      return {
        hashSecPerUncached:
          Number.isFinite(parsed?.hashSecPerUncached) && parsed.hashSecPerUncached >= 0.01 && parsed.hashSecPerUncached <= 10
            ? parsed.hashSecPerUncached
            : defaults.hashSecPerUncached,
        aiSecPerPair:
          Number.isFinite(parsed?.aiSecPerPair) && parsed.aiSecPerPair >= 0.1 && parsed.aiSecPerPair <= 30
            ? parsed.aiSecPerPair
            : defaults.aiSecPerPair,
      };
    } catch (_) {
      return defaults;
    }
  }

  function saveDedupRates(rates) {
    try {
      localStorage.setItem(
        DEDUP_RATES_KEY,
        JSON.stringify({
          hashSecPerUncached: Number(Math.max(0.01, Math.min(10, rates.hashSecPerUncached)).toFixed(4)),
          aiSecPerPair: Number(Math.max(0.1, Math.min(30, rates.aiSecPerPair)).toFixed(3)),
        })
      );
    } catch (_) {
      // Ignore storage errors
    }
  }

  function updateSortPreRunEta() {
    const badge = $('sort-eta-badge');
    if (isRunning) return;
    if (lastSortValidCount <= 0) {
      if (badge) badge.textContent = 'Stima: —';
      if (runStartMs == null && $('elapsed-meta') && $('elapsed-time')?.textContent === '00:00.0') {
        $('elapsed-meta').textContent = 'In attesa di avvio';
      }
      return;
    }
    const estSecs = lastSortValidCount * loadSortAvgSec();
    const label = formatEtaDuration(estSecs);
    if (badge) badge.textContent = `Stima: ${label}`;
    if (runStartMs == null && $('elapsed-meta') && $('elapsed-time')?.textContent === '00:00.0') {
      $('elapsed-meta').textContent = `Previsti ${label} per ${lastSortValidCount} immagini`;
    }
  }

  function updateSortLiveEta() {
    if (!isRunning || runStartMs == null || sortRunTotal <= 0) return;
    const elapsedMs = Math.max(0, performance.now() - runStartMs);
    const badge = $('sort-eta-badge');
    let remMs = 0;
    if (sortRunDone <= 0) {
      remMs = Math.max(0, sortRunTotal * loadSortAvgSec() * 1000 - elapsedMs);
    } else {
      const msPerFile = elapsedMs / sortRunDone;
      remMs = msPerFile * Math.max(0, sortRunTotal - sortRunDone);
      if ($('elapsed-meta')) {
        $('elapsed-meta').textContent = `~${(msPerFile / 1000).toFixed(1)}s / file · ${sortRunDone}/${sortRunTotal}`;
      }
    }
    if (badge) {
      badge.textContent = remMs > 0 ? `Restanti: ${formatEtaDuration(remMs / 1000)}` : 'Quasi finito...';
    }
  }

  function resetElapsedDisplay() {
    if (elapsedTimer) {
      clearInterval(elapsedTimer);
      elapsedTimer = null;
    }
    runStartMs = null;
    const box = $('elapsed-time')?.parentElement;
    if (box) box.classList.remove('is-running');
    if ($('elapsed-time')) $('elapsed-time').textContent = '00:00.0';
    updateSortPreRunEta();
  }

  function startElapsedTimer() {
    if (elapsedTimer) {
      clearInterval(elapsedTimer);
      elapsedTimer = null;
    }
    runStartMs = performance.now();
    const box = $('elapsed-time')?.parentElement;
    if (box) box.classList.add('is-running');
    $('elapsed-time').textContent = '00:00.0';
    $('elapsed-meta').textContent = 'In elaborazione...';
    updateSortLiveEta();
    elapsedTimer = setInterval(() => {
      if (runStartMs != null) {
        $('elapsed-time').textContent = formatElapsed(performance.now() - runStartMs);
        updateSortLiveEta();
      }
    }, 100);
  }

  function stopElapsedTimer(totalDone, saveCalibration = false, wasCancelled = false) {
    if (elapsedTimer) {
      clearInterval(elapsedTimer);
      elapsedTimer = null;
    }
    const box = $('elapsed-time')?.parentElement;
    if (box) box.classList.remove('is-running');
    if (runStartMs == null) {
      $('elapsed-time').textContent = '00:00.0';
      if ($('sort-eta-badge')) $('sort-eta-badge').textContent = 'Stima: —';
      updateSortPreRunEta();
      return;
    }
    const elapsedMs = Math.max(0, performance.now() - runStartMs);
    runStartMs = null;
    $('elapsed-time').textContent = formatElapsed(elapsedMs);
    if ($('sort-eta-badge')) {
      $('sort-eta-badge').textContent = wasCancelled ? 'Interrotto' : 'Completato';
    }
    if (totalDone > 0) {
      const avgSec = elapsedMs / 1000 / totalDone;
      if (saveCalibration && !wasCancelled) {
        saveSortAvgSec(avgSec);
      }
      $('elapsed-meta').textContent = `~${avgSec.toFixed(1)}s / file (${totalDone} totali)`;
    } else {
      $('elapsed-meta').textContent = 'Completato';
    }
  }

  function setPhotoProgress(percent) {
    currentPhotoPct = Math.max(0, Math.min(100, Math.round(percent)));
    $('progress-pct').textContent = `${currentPhotoPct}%`;
    $('progress-fill').style.width = `${currentPhotoPct}%`;
  }

  function startPhotoEase(targetMax = 80) {
    stopPhotoEase();
    photoEaseTimer = setInterval(() => {
      if (currentPhotoPct < targetMax) {
        setPhotoProgress(currentPhotoPct + 3);
      } else {
        stopPhotoEase();
      }
    }, 240);
  }

  const $ = (id) => document.getElementById(id);

  // Load SVG sprite inline so <use href="#icon"> works everywhere
  async function loadSprite() {
    try {
      const resp = await fetch('assets/icons/sprite.svg');
      if (resp.ok) {
        $('sprite-host').innerHTML = await resp.text();
      }
    } catch (e) {
      console.warn('Sprite load warning:', e);
    }
  }

  function toast(message, variant = 'ok') {
    const stack = $('toast-stack');
    const el = document.createElement('div');
    el.className = 'toast' + (variant === 'warn' ? ' toast--warn' : variant === 'crit' ? ' toast--crit' : '');
    el.textContent = message;
    stack.appendChild(el);
    setTimeout(() => {
      el.style.opacity = '0';
      el.style.transition = 'opacity 180ms';
      setTimeout(() => el.remove(), 200);
    }, 3400);
  }

  function setStatus(text, mode = 'ready') {
    const pill = $('status-pill');
    pill.textContent = text;
    pill.classList.remove('is-running', 'is-error');
    if (mode === 'running') pill.classList.add('is-running');
    if (mode === 'error') pill.classList.add('is-error');
  }

  async function copyTextToClipboard(text) {
    if (!text) return;
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        toast(`Copiato: ${text}`);
        return;
      }
    } catch (_) {
      // Fallback below
    }
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    try {
      document.execCommand('copy');
      toast(`Copiato: ${text}`);
    } catch (err) {
      toast(`Impossibile copiare: ${err}`, 'warn');
    } finally {
      ta.remove();
    }
  }

  function setTelemetryPreview(dataUrl) {
    const box = $('progress-preview-box');
    if (!box) return;
    if (dataUrl) {
      box.classList.add('is-live');
      renderThumbImage(box, dataUrl, 'Anteprima corrente');
    } else {
      box.classList.remove('is-live');
      box.innerHTML = '<svg class="i"><use href="#image"></use></svg>';
    }
  }

  function switchTab(tabName) {
    document.querySelectorAll('.tab[data-tab]').forEach((btn) => {
      btn.setAttribute('aria-selected', btn.dataset.tab === tabName ? 'true' : 'false');
    });
    document.querySelectorAll('.screen[data-screen]').forEach((sec) => {
      sec.hidden = sec.dataset.screen !== tabName;
    });
  }

  function normalizeTabOrder(order) {
    const valid = new Set(DEFAULT_TAB_ORDER);
    const out = [];
    if (Array.isArray(order)) {
      order.forEach((id) => {
        if (valid.has(id) && !out.includes(id)) out.push(id);
      });
    }
    DEFAULT_TAB_ORDER.forEach((id) => {
      if (!out.includes(id)) out.push(id);
    });
    return out;
  }

  function loadTabOrder() {
    try {
      const raw = localStorage.getItem(TAB_ORDER_STORAGE_KEY);
      if (!raw) return [...DEFAULT_TAB_ORDER];
      return normalizeTabOrder(JSON.parse(raw));
    } catch (_) {
      return [...DEFAULT_TAB_ORDER];
    }
  }

  function saveTabOrder(order) {
    const normalized = normalizeTabOrder(order);
    try {
      localStorage.setItem(TAB_ORDER_STORAGE_KEY, JSON.stringify(normalized));
    } catch (_) {
      // Ignore storage quota/availability errors
    }
    return normalized;
  }

  function getCurrentTabOrder() {
    const nav = $('main-tabs');
    if (!nav) return [...DEFAULT_TAB_ORDER];
    const ids = Array.from(nav.querySelectorAll('.tab[data-tab]')).map((b) => b.dataset.tab);
    return normalizeTabOrder(ids);
  }

  function renderTabOrderSettings() {
    const host = $('tab-order-list');
    if (!host) return;
    const order = getCurrentTabOrder();
    host.innerHTML = '';
    order.forEach((tabId, idx) => {
      const chip = document.createElement('div');
      chip.className = 'tab-order-chip';

      const leftBtn = document.createElement('button');
      leftBtn.type = 'button';
      leftBtn.className = 'tab-order-btn';
      leftBtn.textContent = '◀';
      leftBtn.title = 'Sposta a sinistra';
      leftBtn.disabled = idx === 0;
      leftBtn.addEventListener('click', () => {
        if (idx === 0) return;
        const next = [...order];
        [next[idx - 1], next[idx]] = [next[idx], next[idx - 1]];
        applyTabOrder(saveTabOrder(next));
      });

      const name = document.createElement('span');
      name.className = 'tab-order-name';
      name.textContent = TAB_LABELS[tabId] || tabId;

      const rightBtn = document.createElement('button');
      rightBtn.type = 'button';
      rightBtn.className = 'tab-order-btn';
      rightBtn.textContent = '▶';
      rightBtn.title = 'Sposta a destra';
      rightBtn.disabled = idx === order.length - 1;
      rightBtn.addEventListener('click', () => {
        if (idx >= order.length - 1) return;
        const next = [...order];
        [next[idx], next[idx + 1]] = [next[idx + 1], next[idx]];
        applyTabOrder(saveTabOrder(next));
      });

      chip.appendChild(leftBtn);
      chip.appendChild(name);
      chip.appendChild(rightBtn);
      host.appendChild(chip);
    });
  }

  function applyTabOrder(order) {
    const nav = $('main-tabs');
    if (!nav) return;
    const normalized = normalizeTabOrder(order);
    const byId = new Map();
    nav.querySelectorAll('.tab[data-tab]').forEach((btn) => {
      byId.set(btn.dataset.tab, btn);
    });
    normalized.forEach((id) => {
      const btn = byId.get(id);
      if (btn) nav.appendChild(btn);
    });
    renderTabOrderSettings();
  }

  function setupTabReordering() {
    const nav = $('main-tabs');
    if (!nav) return;

    applyTabOrder(loadTabOrder());

    const resetBtn = $('btn-reset-tab-order');
    if (resetBtn) {
      resetBtn.addEventListener('click', () => {
        applyTabOrder(saveTabOrder(DEFAULT_TAB_ORDER));
        toast('Ordine schede ripristinato.');
      });
    }

    let draggingId = null;
    const clearDropMarkers = () => {
      nav.querySelectorAll('.tab[data-tab]').forEach((b) => {
        b.classList.remove('is-drop-before', 'is-drop-after');
      });
    };

    nav.querySelectorAll('.tab[data-tab]').forEach((btn) => {
      btn.addEventListener('dragstart', (e) => {
        draggingId = btn.dataset.tab;
        btn.classList.add('is-dragging');
        if (e.dataTransfer) {
          e.dataTransfer.effectAllowed = 'move';
          e.dataTransfer.setData('text/plain', draggingId);
        }
      });

      btn.addEventListener('dragover', (e) => {
        if (!draggingId || draggingId === btn.dataset.tab) return;
        e.preventDefault();
        if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
        clearDropMarkers();
        const rect = btn.getBoundingClientRect();
        const after = e.clientX > rect.left + rect.width / 2;
        btn.classList.add(after ? 'is-drop-after' : 'is-drop-before');
      });

      btn.addEventListener('dragleave', (e) => {
        if (!btn.contains(e.relatedTarget)) {
          btn.classList.remove('is-drop-before', 'is-drop-after');
        }
      });

      btn.addEventListener('drop', (e) => {
        e.preventDefault();
        const sourceId = draggingId || e.dataTransfer?.getData('text/plain');
        const targetId = btn.dataset.tab;
        const dropAfter = btn.classList.contains('is-drop-after');
        clearDropMarkers();
        if (!sourceId || !targetId || sourceId === targetId) return;
        const draggedBtn = nav.querySelector(`.tab[data-tab="${sourceId}"]`);
        if (!draggedBtn) return;
        if (dropAfter) {
          btn.after(draggedBtn);
        } else {
          btn.before(draggedBtn);
        }
        saveTabOrder(getCurrentTabOrder());
        renderTabOrderSettings();
      });

      btn.addEventListener('dragend', () => {
        draggingId = null;
        btn.classList.remove('is-dragging');
        clearDropMarkers();
      });
    });
  }

  function readFormIntoConfig() {
    if (!config) return;
    config.source_dir = $('input-source').value.trim();
    config.dest_dir = $('input-dest').value.trim();
    if (!isCreatingApiPreset) {
      config.api_url = $('input-api-url').value.trim();
      config.api_key = $('input-api-key').value;
      config.model = $('input-model').value.trim() || 'default';
      config.timeout_secs = Math.max(5, Number($('input-timeout').value) || 60);
      const activePreset = (config.api_presets || []).find(
        (p) => p.name.toLowerCase() === (config.active_api_preset || '').toLowerCase()
      );
      if (activePreset) {
        activePreset.api_url = config.api_url;
        activePreset.api_key = config.api_key;
        activePreset.model = config.model;
        activePreset.timeout_secs = config.timeout_secs;
      }
    }
    config.threshold = Number($('input-threshold').value) / 100;
    config.fallback_folder = $('input-fallback').value.trim() || 'da_rivedere';
    config.max_size = Math.max(64, Number($('input-max-size').value) || 768);
    config.jpeg_quality = Math.min(100, Math.max(10, Number($('input-quality').value) || 85));
    config.state_prompt = $('input-state-prompt').value.trim();
    config.instructions_prompt = $('input-instr-prompt').value.trim();

    // Auto-sync any pending category editor changes
    const currentCat = config.categories?.[selectedCatIndex];
    if (currentCat && !$('input-cat-name').disabled) {
      const editedName = $('input-cat-name').value.trim();
      if (editedName) {
        currentCat.name = editedName;
        currentCat.description = $('input-cat-desc').value.trim();
      }
    }
  }

  function renderActionSelector() {
    const isMove = config.action === 'move';
    $('action-value-label').textContent = isMove ? 'MOVE (Sposta originali)' : 'COPY (Copia sicura)';
    $('kpi-action-foot').textContent = `Modalità: ${config.action.toUpperCase()}`;
    $('move-warning').hidden = !isMove;
    const revBadge = $('review-action-badge');
    if (revBadge) {
      revBadge.textContent = `MODALITÀ: ${config.action.toUpperCase()}`;
      revBadge.className = 'badge ' + (isMove ? 'badge--warn' : 'badge--ok');
    }
    document.querySelectorAll('.cp-sel-pip').forEach((pip) => {
      pip.classList.toggle('is-active', pip.dataset.actionVal === config.action);
    });
  }

  function moveCategory(fromIdx, delta) {
    const cats = config?.categories;
    if (!cats) return;
    const toIdx = fromIdx + delta;
    if (toIdx < 0 || toIdx >= cats.length) return;
    const [moved] = cats.splice(fromIdx, 1);
    cats.splice(toIdx, 0, moved);
    if (selectedCatIndex === fromIdx) {
      selectedCatIndex = toIdx;
    } else if (selectedCatIndex === toIdx) {
      selectedCatIndex = fromIdx;
    }
    renderCategories();
  }

  function renderCategories() {
    const list = $('cat-list');
    list.innerHTML = '';
    const cats = config.categories || [];
    $('tab-cat-count').textContent = String(cats.length);
    $('kpi-categories').textContent = String(cats.length);
    $('kpi-fallback-foot').textContent = `+ fallback: ${config.fallback_folder}`;

    if (selectedCatIndex >= cats.length) {
      selectedCatIndex = Math.max(0, cats.length - 1);
    }

    const filteredCats = cats
      .map((cat, idx) => ({ cat, idx }))
      .filter(({ cat }) => !catSearchQuery || cat.name.toLowerCase().includes(catSearchQuery));

    if (filteredCats.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'hint';
      empty.textContent = 'Nessuna categoria trovata con questo nome.';
      list.appendChild(empty);
    }

    filteredCats.forEach(({ cat, idx }) => {
      const card = document.createElement('div');
      card.className = 'cat-item' + (idx === selectedCatIndex ? ' is-selected' : '');
      card.tabIndex = 0;
      card.setAttribute('role', 'button');
      card.innerHTML = `
        <div class="cat-item-head">
          <span class="cat-item-name">
            <svg class="i"><use href="#shard"></use></svg>
            <span></span>
          </span>
          <span class="cat-item-actions">
            <button type="button" class="cat-move-btn" data-dir="-1" title="Sposta su">▲</button>
            <button type="button" class="cat-move-btn" data-dir="1" title="Sposta giù">▼</button>
            <span class="badge">${String(idx + 1).padStart(2, '0')}</span>
          </span>
        </div>
        <div class="cat-item-desc"></div>
      `;
      card.querySelector('.cat-item-name span').textContent = cat.name;
      card.querySelector('.cat-item-desc').textContent = cat.description || '(Nessuna descrizione)';

      const upBtn = card.querySelector('[data-dir="-1"]');
      const downBtn = card.querySelector('[data-dir="1"]');
      if (catSearchQuery) {
        upBtn.disabled = true;
        downBtn.disabled = true;
        upBtn.title = 'Pulisci la ricerca per riordinare';
        downBtn.title = 'Pulisci la ricerca per riordinare';
      } else {
        upBtn.disabled = idx === 0;
        downBtn.disabled = idx === cats.length - 1;
      }
      upBtn.addEventListener('click', (e) => {
        e.stopPropagation();
        moveCategory(idx, -1);
      });
      downBtn.addEventListener('click', (e) => {
        e.stopPropagation();
        moveCategory(idx, 1);
      });

      card.addEventListener('click', () => {
        selectedCatIndex = idx;
        renderCategories();
      });
      card.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          selectedCatIndex = idx;
          renderCategories();
        }
      });
      list.appendChild(card);
    });

    const current = cats[selectedCatIndex];
    if (current) {
      $('cat-editor-title').textContent = `${String(selectedCatIndex + 1).padStart(2, '0')} · ${current.name.toUpperCase()}`;
      $('input-cat-name').value = current.name;
      $('input-cat-desc').value = current.description;
      $('input-cat-name').disabled = false;
      $('input-cat-desc').disabled = false;
      $('btn-cat-apply').disabled = false;
      $('btn-cat-delete').disabled = cats.length <= 1;
      $('btn-cat-up').disabled = selectedCatIndex === 0;
      $('btn-cat-down').disabled = selectedCatIndex === cats.length - 1;
    } else {
      $('cat-editor-title').textContent = 'Nessuna categoria';
      $('input-cat-name').value = '';
      $('input-cat-desc').value = '';
      $('input-cat-name').disabled = true;
      $('input-cat-desc').disabled = true;
      $('btn-cat-apply').disabled = true;
      $('btn-cat-delete').disabled = true;
      $('btn-cat-up').disabled = true;
      $('btn-cat-down').disabled = true;
    }
  }

  async function refreshProfilesUI() {
    if (!invoke || !config) return;
    try {
      profiles = await invoke('list_profiles');
      const select = $('select-cat-profile');
      select.innerHTML = '';
      const activeId = config.active_category_profile || 'default';
      profiles.forEach((p) => {
        const opt = document.createElement('option');
        opt.value = p.id;
        opt.textContent = `${p.id}.json`;
        if (p.id === activeId) opt.selected = true;
        select.appendChild(opt);
      });
      const activeObj = profiles.find((p) => p.id === activeId);
      $('active-profile-path').textContent = activeObj ? activeObj.path : `${activeId}.json`;
      $('btn-del-cat-json').disabled = activeId === 'default';
    } catch (err) {
      toast(`Errore caricamento profili JSON: ${err}`, 'crit');
    }
  }

  function renderExtensions() {
    const host = $('ext-list');
    host.innerHTML = '';
    (config.valid_extensions || []).forEach((ext, idx) => {
      const chip = document.createElement('span');
      chip.className = 'ext-chip is-active';
      const lbl = document.createElement('span');
      lbl.textContent = ext;
      const del = document.createElement('button');
      del.type = 'button';
      del.className = 'ext-remove';
      del.textContent = '×';
      del.title = `Rimuovi ${ext}`;
      del.addEventListener('click', () => {
        if (config.valid_extensions.length <= 1) {
          toast('Deve rimanere almeno un’estensione attiva.', 'warn');
          return;
        }
        config.valid_extensions.splice(idx, 1);
        renderExtensions();
        refreshScan();
        refreshDedupScan();
      });
      chip.appendChild(lbl);
      chip.appendChild(del);
      host.appendChild(chip);
    });
  }

  function renderSubfoldersToggle() {
    const enabled = Boolean(config.include_subfolders);
    const btn = $('toggle-subfolders');
    btn.setAttribute('aria-checked', enabled ? 'true' : 'false');
    $('toggle-subfolders-state').textContent = enabled ? 'ON' : 'OFF';
  }

  function renderApiPresets() {
    const select = $('select-api-preset');
    if (!select || !config) return;
    select.innerHTML = '';

    const presets = config.api_presets || [];
    presets.forEach((preset) => {
      const opt = document.createElement('option');
      opt.value = preset.name;
      opt.textContent = preset.name;
      if (!isCreatingApiPreset && preset.name.toLowerCase() === (config.active_api_preset || '').toLowerCase()) {
        opt.selected = true;
      }
      select.appendChild(opt);
    });

    if (isCreatingApiPreset) {
      const draftOpt = document.createElement('option');
      draftOpt.value = '__new__';
      draftOpt.textContent = '+ Nuova configurazione...';
      draftOpt.selected = true;
      select.appendChild(draftOpt);
    }

    $('api-preset-name-group').hidden = !isCreatingApiPreset;
  }

  function populateUI() {
    $('input-source').value = config.source_dir;
    $('input-dest').value = config.dest_dir;
    $('input-api-url').value = config.api_url;
    $('input-api-key').value = config.api_key;
    const pct = Math.round((config.threshold ?? 0.6) * 100);
    $('input-threshold').value = String(pct);
    $('threshold-display').textContent = `${pct}%`;
    $('kpi-threshold').textContent = `${pct}%`;
    $('input-fallback').value = config.fallback_folder;
    $('input-model').value = config.model;
    $('input-timeout').value = String(config.timeout_secs);
    $('input-max-size').value = String(config.max_size);
    $('input-quality').value = String(config.jpeg_quality);
    $('input-state-prompt').value = config.state_prompt;
    $('input-instr-prompt').value = config.instructions_prompt;

    renderSubfoldersToggle();
    renderActionSelector();
    renderCategories();
    renderExtensions();
    renderApiPresets();
    if ($('input-dedup-dir') && !$('input-dedup-dir').value.trim()) {
      $('input-dedup-dir').value = config.source_dir || config.dest_dir || '';
    }
    renderDedupToggles();
  }

  async function refreshScan() {
    if (!invoke || !config) return;
    readFormIntoConfig();
    try {
      const summary = await invoke('scan_source', { config });
      lastSortValidCount = summary.source_exists ? summary.valid_count : 0;
      $('kpi-valid').textContent = String(summary.valid_count);
      $('kpi-ignored').textContent = String(summary.ignored_count);
      $('overlap-warning').hidden = !summary.source_inside_dest;

      if (!summary.source_exists) {
        $('source-status-hint').textContent = 'CARTELLA NON TROVATA';
        $('kpi-valid-foot').textContent = 'Percorso sorgente inesistente';
        $('scan-ignored-detail').textContent = 'Controlla il percorso della cartella sorgente.';
        updateSortPreRunEta();
        return;
      }

      $('source-status-hint').textContent = `${summary.total_files} file totali`;
      $('kpi-valid-foot').textContent = `Su ${summary.total_files} file nella cartella`;

      const ignoredEntries = Object.entries(summary.ignored_by_ext || {});
      if (ignoredEntries.length === 0) {
        $('kpi-ignored-foot').textContent = 'Nessun file da escludere';
        $('scan-ignored-detail').textContent = `Tutti i ${summary.valid_count} file presenti rientrano nelle estensioni valide.`;
      } else {
        const parts = ignoredEntries.map(([ext, count]) => `${ext} (${count})`);
        $('kpi-ignored-foot').textContent = `${ignoredEntries.length} tipi → cartella 'esclusi'`;
        $('scan-ignored-detail').textContent = `Estensioni ignorate (andranno in 'esclusi'): ${parts.join(' · ')}`;
      }
      updateSortPreRunEta();
    } catch (err) {
      toast(`Errore scansione: ${err}`, 'crit');
    }
  }

  async function saveCurrentConfig(silent = false) {
    if (!invoke || !config) return false;
    readFormIntoConfig();
    try {
      config = await invoke('save_config', { config });
      if (!silent) toast('Configurazione salvata.');
      return true;
    } catch (err) {
      toast(`Errore configurazione: ${err}`, 'crit');
      return false;
    }
  }

  async function runApiTest() {
    if (!invoke || !config) return;
    readFormIntoConfig();
    const testCfg = {
      ...config,
      api_url: $('input-api-url').value.trim(),
      api_key: $('input-api-key').value,
      model: $('input-model').value.trim() || 'default',
      timeout_secs: Math.max(5, Number($('input-timeout').value) || 60),
    };
    const banner = $('api-test-banner');
    const title = $('api-test-title');
    const msg = $('api-test-msg');
    banner.hidden = false;
    banner.className = 'alert';
    title.textContent = 'Verifica in corso...';
    msg.textContent = `Invio di un'immagine di prova a ${testCfg.api_url}...`;

    try {
      const res = await invoke('test_api', { config: testCfg });
      banner.className = 'alert ' + (res.ok ? 'alert--ok' : 'alert--crit');
      title.textContent = res.ok ? 'Connessione OK' : 'Connessione fallita';
      msg.textContent = res.message;
      toast(res.message, res.ok ? 'ok' : 'crit');
    } catch (err) {
      banner.className = 'alert alert--crit';
      title.textContent = 'Errore';
      msg.textContent = String(err);
      toast(`Test API fallito: ${err}`, 'crit');
    }
  }

  function renderLogTitleCounts() {
    const host = $('log-title-counts');
    if (!host) return;
    host.innerHTML = '';
    const entries = Object.entries(sessionCounts);
    if (entries.length === 0) return;

    entries.forEach(([cat, count]) => {
      const item = document.createElement('span');
      const isWarn = cat === config?.fallback_folder || cat === 'esclusi';
      item.className = 'log-title-count-item' + (isWarn ? ' is-warn' : '');

      const sep = document.createElement('span');
      sep.className = 'log-title-count-sep';
      sep.textContent = '//';

      const name = document.createElement('span');
      name.className = 'log-title-count-name';
      name.textContent = cat;

      const val = document.createElement('span');
      val.className = 'log-title-count-val';
      val.textContent = String(count);

      item.appendChild(sep);
      item.appendChild(name);
      item.appendChild(val);
      host.appendChild(item);
    });
  }

  function renderLiveCounters() {
    renderLogTitleCounts();
    const host = $('live-counters');
    const entries = Object.entries(sessionCounts);
    if (entries.length === 0) {
      host.innerHTML = '<span class="hint" style="margin: 0;">Nessuna immagine elaborata in questa sessione.</span>';
      return;
    }
    host.innerHTML = '';
    entries.forEach(([cat, count]) => {
      const item = document.createElement('div');
      item.className = 'cat-counter' + (cat === config.fallback_folder ? ' is-fallback' : '');
      const nameSpan = document.createElement('span');
      nameSpan.textContent = cat;
      const strong = document.createElement('strong');
      strong.textContent = String(count);
      item.appendChild(nameSpan);
      item.appendChild(strong);
      host.appendChild(item);
    });
  }

  function buildLogRows(tbody, entries, expandedSet, onToggleExpand) {
    tbody.innerHTML = '';
    entries.forEach((entry) => {
      const tr = document.createElement('tr');
      const scores = entry.topScores || entry.top_scores || [];
      const hasScores = Array.isArray(scores) && scores.length > 0;
      const isExpanded = hasScores && expandedSet.has(entry.id);
      const filePath = entry.filePath || entry.file_path || '';

      if (hasScores) {
        tr.className = 'log-row-clickable' + (isExpanded ? ' is-expanded' : '');
        tr.title = 'Clicca per mostrare le 3 percentuali maggiori';
      }

      const badgeClass =
        entry.status === 'ok'
          ? 'badge badge--ok'
          : entry.status === 'fallback'
          ? 'badge badge--warn'
          : entry.status === 'excluded'
          ? 'badge badge--muted'
          : 'badge badge--crit';
      const statusText =
        entry.status === 'error'
          ? 'ERRORE'
          : entry.status === 'excluded'
          ? entry.action === 'in_place'
            ? 'GIÀ IN ESCLUSI'
            : `ESCLUSI (${(entry.action || 'copy').toUpperCase()})`
          : entry.action === 'in_place'
          ? entry.status === 'fallback'
            ? 'GIÀ IN FALLBACK'
            : 'GIÀ SUL POSTO'
          : entry.status === 'fallback'
          ? 'DA RIVEDERE'
          : (entry.action || 'copy').toUpperCase();

      const chevronHtml = hasScores
        ? `<span class="log-chevron">${isExpanded ? '▾' : '▸'}</span>`
        : '<span class="log-chevron">·</span>';

      tr.innerHTML = `
        <td class="mono">${chevronHtml}${entry.index}</td>
        <td class="mono" style="color: var(--text);"></td>
        <td class="mono"></td>
        <td class="mono"></td>
        <td><span class="${badgeClass}">${statusText}</span></td>
        <td></td>
      `;
      const fileCell = document.createElement('div');
      fileCell.className = 'log-file-cell';
      const nameSpan = document.createElement('span');
      nameSpan.className = 'log-file-name';
      nameSpan.textContent = entry.filename;
      nameSpan.title = entry.filename;
      const copyBtn = document.createElement('button');
      copyBtn.type = 'button';
      copyBtn.className = 'btn btn--sm btn--muted btn-copy-inline';
      copyBtn.title = `Copia nome file (${entry.filename})`;
      copyBtn.innerHTML = '<svg class="i"><use href="#copy"></use></svg>';
      copyBtn.addEventListener('click', (e) => {
        e.stopPropagation();
        copyTextToClipboard(entry.filename);
      });
      fileCell.appendChild(nameSpan);
      fileCell.appendChild(copyBtn);
      tr.children[1].appendChild(fileCell);

      tr.children[2].textContent = entry.category || '—';
      tr.children[3].textContent = entry.probability != null ? `${Math.round(entry.probability * 100)}%` : '—';
      if (entry.message) {
        tr.children[4].title = entry.message;
        const msgEl = document.createElement('div');
        msgEl.className = 'hint hint--error';
        msgEl.style.marginTop = '4px';
        msgEl.textContent = entry.message;
        tr.children[4].appendChild(msgEl);
      }

      if (filePath) {
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'btn btn--sm btn--muted btn-reveal';
        btn.title = `Mostra nel File Explorer:\n${filePath}`;
        btn.innerHTML = `<svg class="i"><use href="#folder"></use></svg> Apri`;
        btn.addEventListener('click', async (e) => {
          e.stopPropagation();
          if (!invoke) return;
          try {
            await invoke('reveal_in_explorer', { path: filePath });
          } catch (err) {
            toast(String(err), 'warn');
          }
        });
        tr.children[5].appendChild(btn);
      } else {
        tr.children[5].textContent = '—';
      }

      if (hasScores) {
        tr.addEventListener('click', () => onToggleExpand(entry.id));
      }

      tbody.appendChild(tr);

      if (isExpanded) {
        const detailTr = document.createElement('tr');
        detailTr.className = 'log-detail-row';
        const td = document.createElement('td');
        td.colSpan = 6;

        const box = document.createElement('div');
        box.className = 'log-detail-box';

        const title = document.createElement('div');
        title.className = 'log-detail-title';
        title.textContent = `Top ${scores.length} probabilità del modello`;
        box.appendChild(title);

        const listEl = document.createElement('div');
        listEl.className = 'top-scores-list';

        scores.forEach((sc, idx) => {
          const pctNum = Math.max(0, Math.min(100, (sc.probability || 0) * 100));
          const rowItem = document.createElement('div');
          let itemCls = 'top-score-item';
          let barCls = 'progress-fill';
          if (idx === 0 && entry.status === 'fallback') {
            itemCls += ' is-warn';
            barCls += ' progress-fill--warn';
          } else if (idx > 0) {
            itemCls += ' is-dim';
            barCls += ' progress-fill--crit';
          }
          rowItem.className = itemCls;

          const rank = document.createElement('span');
          rank.className = 'top-score-rank';
          rank.textContent = `#${idx + 1}`;

          const name = document.createElement('span');
          name.className = 'top-score-name';
          name.textContent = sc.category;
          name.title = sc.category;

          const track = document.createElement('div');
          track.className = 'progress-track';
          const fill = document.createElement('div');
          fill.className = barCls;
          fill.style.width = `${pctNum.toFixed(1)}%`;
          track.appendChild(fill);

          const pct = document.createElement('span');
          pct.className = 'top-score-pct';
          pct.textContent = `${pctNum.toFixed(1)}%`;

          rowItem.appendChild(rank);
          rowItem.appendChild(name);
          rowItem.appendChild(track);
          rowItem.appendChild(pct);
          listEl.appendChild(rowItem);
        });

        box.appendChild(listEl);
        td.appendChild(box);
        detailTr.appendChild(td);
        tbody.appendChild(detailTr);
      }
    });
  }

  function renderLogs() {
    $('tab-log-count').textContent = String(logs.length);
    const tbody = $('log-tbody');
    const filtered = logs.filter((entry) => {
      if (logFilter === 'all') return true;
      return entry.status === logFilter;
    });

    if (filtered.length === 0) {
      tbody.innerHTML = `
        <tr>
          <td colspan="6" style="text-align: center; padding: 24px; color: var(--text-dim);">
            Nessuna voce per questo filtro.
          </td>
        </tr>
      `;
      return;
    }

    buildLogRows(tbody, filtered, expandedLogIds, (id) => {
      if (expandedLogIds.has(id)) {
        expandedLogIds.delete(id);
      } else {
        expandedLogIds.add(id);
      }
      renderLogs();
    });
  }

  function renderHistory() {
    const host = $('history-list');
    const previousRuns = historyRuns.filter((run) => run.id !== activeRunHistoryId);
    $('history-count-badge').textContent = String(previousRuns.length);

    if (previousRuns.length === 0) {
      host.innerHTML = '<div class="hint" style="margin: 0;">Nessuno smistamento precedente registrato.</div>';
      return;
    }

    host.innerHTML = '';
    previousRuns.forEach((run) => {
      const isOpen = expandedHistoryIds.has(run.id);
      const wrap = document.createElement('div');
      wrap.className = 'history-entry' + (isOpen ? ' is-open' : '');

      const hdr = document.createElement('button');
      hdr.type = 'button';
      hdr.className = 'history-header';

      const title = document.createElement('span');
      title.className = 'history-title';
      title.innerHTML = `<span class="log-chevron">${isOpen ? '▾' : '▸'}</span><span></span>`;
      title.querySelector('span:last-child').textContent = run.label;

      const meta = document.createElement('span');
      meta.className = 'history-meta';
      const exclCount = run.excluded || 0;
      meta.innerHTML = `
        <span class="badge badge--ok">${run.processed} OK</span>
        ${exclCount > 0 ? `<span class="badge badge--muted">${exclCount} ESCLUSI</span>` : ''}
        ${run.errors > 0 ? `<span class="badge badge--crit">${run.errors} ERRORI</span>` : ''}
        ${run.cancelled ? '<span class="badge badge--warn">INTERROTTO</span>' : ''}
        <span class="badge">${(run.action || 'copy').toUpperCase()}</span>
      `;

      hdr.appendChild(title);
      hdr.appendChild(meta);
      hdr.addEventListener('click', () => {
        if (expandedHistoryIds.has(run.id)) {
          expandedHistoryIds.delete(run.id);
        } else {
          expandedHistoryIds.add(run.id);
        }
        renderHistory();
      });
      wrap.appendChild(wrapHeaderAndBody(hdr, run, isOpen));
      host.appendChild(wrap);
    });
  }

  function wrapHeaderAndBody(hdr, run, isOpen) {
    const frag = document.createDocumentFragment();
    frag.appendChild(hdr);
    if (!isOpen) return frag;

    const body = document.createElement('div');
    body.className = 'history-body';

    const paths = document.createElement('div');
    paths.className = 'history-paths';
    paths.textContent = `${run.source_dir}  →  ${run.dest_dir}`;
    body.appendChild(paths);

    const countEntries = Object.entries(run.counts || {});
    if (countEntries.length > 0) {
      const counters = document.createElement('div');
      counters.className = 'cat-counters';
      counters.style.marginTop = '0';
      countEntries.forEach(([cat, count]) => {
        const c = document.createElement('div');
        c.className = 'cat-counter' + (cat === config?.fallback_folder || cat === 'esclusi' ? ' is-fallback' : '');
        const s = document.createElement('span');
        s.textContent = cat;
        const st = document.createElement('strong');
        st.textContent = String(count);
        c.appendChild(s);
        c.appendChild(st);
        counters.appendChild(c);
      });
      body.appendChild(counters);
    }

    const items = (run.items || []).map((item, i) => ({
      ...item,
      id: `${run.id}_${i}_${item.index}`,
    }));

    if (items.length > 0) {
      const tableWrap = document.createElement('div');
      tableWrap.className = 'table-wrap log-scroll cp-scroll';
      tableWrap.style.maxHeight = '280px';
      tableWrap.style.marginTop = '0';
      tableWrap.innerHTML = `
        <table class="table">
          <thead>
            <tr>
              <th>#</th>
              <th>File</th>
              <th>Categoria</th>
              <th>Confidenza</th>
              <th>Esito</th>
              <th>Posizione</th>
            </tr>
          </thead>
          <tbody></tbody>
        </table>
      `;
      const tbody = tableWrap.querySelector('tbody');
      buildLogRows(tbody, items, expandedHistoryItemIds, (id) => {
        if (expandedHistoryItemIds.has(id)) {
          expandedHistoryItemIds.delete(id);
        } else {
          expandedHistoryItemIds.add(id);
        }
        renderHistory();
      });
      body.appendChild(tableWrap);
    }

    frag.appendChild(body);
    return frag;
  }

  async function refreshHistory() {
    if (!invoke) return;
    try {
      historyRuns = await invoke('get_history');
      renderHistory();
    } catch (err) {
      toast(`Errore caricamento cronologia: ${err}`, 'crit');
    }
  }

  function setRunningUI(running) {
    isRunning = running;
    $('btn-start').disabled = running;
    $('btn-stop').disabled = !running;
    $('btn-scan').disabled = running;
    $('btn-reset-defaults').disabled = running;
    $('btn-save-top').disabled = running;
    $('btn-pick-source').disabled = running;
    $('btn-pick-dest').disabled = running;
    $('input-source').disabled = running;
    $('input-dest').disabled = running;
    $('toggle-subfolders').disabled = running;
    $('btn-action-prev').disabled = running;
    $('btn-action-next').disabled = running;
  }

  function handleSortEvent(ev) {
    switch (ev.kind) {
      case 'started': {
        stopPhotoEase();
        sortRunTotal = ev.total || 0;
        sortRunDone = 0;
        logs = [];
        expandedLogIds.clear();
        activeRunHistoryId = null;
        renderLogs();
        sessionCounts = {};
        renderLiveCounters();
        $('progress-ratio').textContent = `FOTO 0 / ${ev.total}`;
        setPhotoProgress(0);
        setTelemetryPreview(null);
        $('progress-fill').className = 'progress-fill';
        $('progress-current-file').textContent =
          ev.total > 0 ? `Preparazione di ${ev.total} file...` : 'Nessun file trovato nella cartella.';
        $('progress-stage-label').textContent = ev.total > 0 ? 'Avvio motore Rust...' : 'In attesa';
        setStatus('IN ESECUZIONE', 'running');
        if (ev.total > 0) {
          startElapsedTimer();
        } else {
          resetElapsedDisplay();
        }
        refreshHistory();
        break;
      }
      case 'photo_stage': {
        stopPhotoEase();
        $('progress-ratio').textContent = `FOTO ${ev.index} / ${ev.total}`;
        $('progress-current-file').textContent = ev.filename;
        $('progress-stage-label').textContent = ev.stage;
        $('progress-fill').className = 'progress-fill';
        setPhotoProgress(ev.percent);
        if (ev.preview_data_url) {
          setTelemetryPreview(ev.preview_data_url);
        } else if (ev.percent < 40) {
          setTelemetryPreview(null);
        }
        if (ev.percent >= 40 && ev.percent < 80) {
          startPhotoEase(80);
        }
        break;
      }
      case 'processed': {
        stopPhotoEase();
        sortRunDone += 1;
        updateSortLiveEta();
        $('progress-ratio').textContent = `FOTO ${ev.index} / ${ev.total}`;
        $('progress-current-file').textContent = ev.filename;
        if (ev.is_excluded) {
          $('progress-stage-label').textContent = `Estensione ignorata → 'esclusi'`;
          $('progress-fill').className = 'progress-fill progress-fill--warn';
        } else {
          const pctLabel = ev.probability != null ? ` (${Math.round(ev.probability * 100)}%)` : '';
          $('progress-stage-label').textContent = `Completata → ${ev.category}${pctLabel}`;
          $('progress-fill').className = ev.is_fallback ? 'progress-fill progress-fill--warn' : 'progress-fill';
        }
        setPhotoProgress(100);

        sessionCounts[ev.category] = (sessionCounts[ev.category] || 0) + 1;
        renderLiveCounters();

        logs.unshift({
          id: nextLogId++,
          index: ev.index,
          filename: ev.filename,
          filePath: ev.file_path || '',
          category: ev.category,
          probability: ev.probability,
          action: ev.action,
          status: ev.is_excluded ? 'excluded' : ev.is_fallback ? 'fallback' : 'ok',
          topScores: ev.top_scores || [],
        });
        renderLogs();
        break;
      }
      case 'error': {
        stopPhotoEase();
        sortRunDone += 1;
        updateSortLiveEta();
        if (ev.total > 0) {
          $('progress-ratio').textContent = `FOTO ${ev.index} / ${ev.total}`;
        }
        $('progress-current-file').textContent = ev.filename;
        $('progress-stage-label').textContent = `Errore: ${ev.message}`;
        $('progress-fill').className = 'progress-fill progress-fill--crit';
        setPhotoProgress(100);
        setTelemetryPreview(null);

        logs.unshift({
          id: nextLogId++,
          index: ev.index,
          filename: ev.filename,
          filePath: ev.file_path || '',
          category: 'ERRORE',
          probability: null,
          action: 'error',
          status: 'error',
          message: ev.message,
          topScores: [],
        });
        renderLogs();
        break;
      }
      case 'finished': {
        stopPhotoEase();
        setRunningUI(false);
        sessionCounts = ev.counts || sessionCounts;
        renderLiveCounters();
        activeRunHistoryId = ev.history_id || null;
        const excl = ev.excluded || 0;
        const totalDone = ev.processed + excl;
        stopElapsedTimer(totalDone, true, Boolean(ev.cancelled));
        if (ev.cancelled) {
          setStatus('INTERROTTO', 'error');
          $('progress-stage-label').textContent = `Elaborazione interrotta (${ev.processed} ok, ${excl} esclusi, ${ev.errors} errori).`;
          toast('Elaborazione interrotta dall’utente.', 'warn');
        } else if (ev.errors > 0) {
          setStatus('COMPLETATO CON ERRORI', 'error');
          $('progress-stage-label').textContent = `Completato: ${ev.processed} ok, ${excl} esclusi, ${ev.errors} errori.`;
          toast(`Completato con ${ev.errors} errori. Controlla il tab Log.`, 'warn');
        } else if (totalDone === 0) {
          setStatus('NESSUN FILE', 'ready');
          $('progress-stage-label').textContent = 'Nessun file trovato nella cartella sorgente.';
          toast('Nessun file trovato! Controlla la cartella o attiva "Includi sottocartelle".', 'warn');
        } else {
          setStatus('COMPLETATO', 'ready');
          const msg = excl > 0
            ? `Completato: ${ev.processed} classificate, ${excl} in 'esclusi'.`
            : `Tutte le foto completate (${ev.processed} smistate).`;
          $('progress-stage-label').textContent = msg;
          toast(msg);
        }
        if (totalDone > 0) {
          dashboardReviewVisible = true;
          if ($('dashboard-review-panel')) $('dashboard-review-panel').hidden = false;
        }
        refreshHistory();
        refreshReview();
        refreshScan();
        break;
      }
    }
  }

  function wireEvents() {
    // Tabs
    document.querySelectorAll('.tab[data-tab]').forEach((btn) => {
      btn.addEventListener('click', () => switchTab(btn.dataset.tab));
    });
    setupTabReordering();

    // Save button
    $('btn-save-top').addEventListener('click', () => saveCurrentConfig(false));

    // Scan button & source/dest edits
    $('btn-scan').addEventListener('click', refreshScan);
    $('input-source').addEventListener('change', refreshScan);
    $('input-dest').addEventListener('change', refreshScan);

    // Folder browser modal pickers
    $('btn-pick-source').addEventListener('click', () => {
      openFolderBrowser('source', $('input-source').value);
    });

    $('btn-pick-dest').addEventListener('click', () => {
      openFolderBrowser('dest', $('input-dest').value);
    });

    $('fb-btn-close').addEventListener('click', closeFolderBrowser);
    $('fb-btn-cancel').addEventListener('click', closeFolderBrowser);
    $('folder-modal').addEventListener('click', (e) => {
      if (e.target === $('folder-modal')) closeFolderBrowser();
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && fbState.open) {
        closeFolderBrowser();
      }
    });

    $('fb-btn-up').addEventListener('click', () => {
      if (fbState.parentPath) {
        navigateFolderBrowser(fbState.parentPath);
      }
    });
    $('fb-btn-go').addEventListener('click', () => {
      navigateFolderBrowser($('fb-path-input').value);
    });
    $('fb-path-input').addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        navigateFolderBrowser($('fb-path-input').value);
      }
    });

    $('fb-btn-new-folder').addEventListener('click', () => {
      const bar = $('fb-new-folder-bar');
      bar.hidden = !bar.hidden;
      if (!bar.hidden) {
        $('fb-new-folder-input').value = '';
        $('fb-new-folder-input').focus();
      }
    });
    $('fb-btn-new-folder-cancel').addEventListener('click', () => {
      $('fb-new-folder-bar').hidden = true;
    });
    const confirmNewFolder = async () => {
      if (!invoke || !fbState.currentPath) return;
      const name = $('fb-new-folder-input').value.trim();
      if (!name) {
        toast('Inserisci un nome per la cartella.', 'warn');
        $('fb-new-folder-input').focus();
        return;
      }
      try {
        const createdPath = await invoke('create_folder_in', {
          parentPath: fbState.currentPath,
          name,
        });
        $('fb-new-folder-bar').hidden = true;
        toast(`Cartella "${name}" creata.`);
        await navigateFolderBrowser(createdPath);
      } catch (err) {
        toast(`Errore creazione cartella: ${err}`, 'crit');
      }
    };
    $('fb-btn-new-folder-confirm').addEventListener('click', confirmNewFolder);
    $('fb-new-folder-input').addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        confirmNewFolder();
      }
    });

    $('fb-btn-select').addEventListener('click', () => {
      if (!fbState.currentPath || !config) return;
      if (fbState.target === 'source') {
        $('input-source').value = fbState.currentPath;
        config.source_dir = fbState.currentPath;
        closeFolderBrowser();
        refreshScan();
      } else if (fbState.target === 'dest') {
        $('input-dest').value = fbState.currentPath;
        config.dest_dir = fbState.currentPath;
        closeFolderBrowser();
        refreshScan();
      } else if (fbState.target === 'dedup') {
        $('input-dedup-dir').value = fbState.currentPath;
        closeFolderBrowser();
        refreshDedupScan({ resetTelemetry: true });
      }
    });

    $('fb-btn-native').addEventListener('click', async () => {
      const target = fbState.target;
      const startPath = fbState.currentPath || undefined;
      closeFolderBrowser();
      if (!dialogOpen) return;
      const picked = await dialogOpen({
        directory: true,
        multiple: false,
        defaultPath: startPath,
        title:
          target === 'source'
            ? 'Seleziona cartella sorgente'
            : target === 'dest'
            ? 'Seleziona cartella destinazione'
            : 'Seleziona cartella per analisi duplicati',
      });
      if (typeof picked === 'string' && picked.length > 0 && config) {
        if (target === 'source') {
          $('input-source').value = picked;
          config.source_dir = picked;
          refreshScan();
        } else if (target === 'dest') {
          $('input-dest').value = picked;
          config.dest_dir = picked;
          refreshScan();
        } else if (target === 'dedup') {
          $('input-dedup-dir').value = picked;
          refreshDedupScan({ resetTelemetry: true });
        }
      }
    });

    $('btn-open-source').addEventListener('click', async () => {
      if (!invoke) return;
      try {
        await invoke('open_in_explorer', { path: $('input-source').value.trim() });
      } catch (err) {
        toast(String(err), 'warn');
      }
    });

    $('btn-open-dest').addEventListener('click', async () => {
      if (!invoke) return;
      try {
        await invoke('open_in_explorer', { path: $('input-dest').value.trim() });
      } catch (err) {
        toast(String(err), 'warn');
      }
    });

    // Subfolders toggle
    $('toggle-subfolders').addEventListener('click', () => {
      config.include_subfolders = !config.include_subfolders;
      renderSubfoldersToggle();
      refreshScan();
    });

    // Action selector (copy / move)
    const toggleAction = () => {
      config.action = config.action === 'copy' ? 'move' : 'copy';
      renderActionSelector();
    };
    $('btn-action-prev').addEventListener('click', toggleAction);
    $('btn-action-next').addEventListener('click', toggleAction);
    document.querySelectorAll('.cp-sel-pip').forEach((pip) => {
      pip.addEventListener('click', () => {
        config.action = pip.dataset.actionVal;
        renderActionSelector();
      });
    });

    // Start & Stop sorting
    $('btn-start').addEventListener('click', async () => {
      if (!invoke || isRunning) return;
      readFormIntoConfig();
      const ok = await saveCurrentConfig(true);
      if (!ok) return;

      // Clear current logs before starting a new sorting run
      logs = [];
      expandedLogIds.clear();
      activeRunHistoryId = null;
      dashboardReviewVisible = false;
      if ($('dashboard-review-panel')) $('dashboard-review-panel').hidden = true;
      setTelemetryPreview(null);
      renderLogs();
      await refreshHistory();

      setRunningUI(true);
      try {
        await invoke('start_sorting', { config });
      } catch (err) {
        stopElapsedTimer(0);
        setRunningUI(false);
        setStatus('ERRORE', 'error');
        toast(`Impossibile avviare: ${err}`, 'crit');
      }
    });

    $('btn-stop').addEventListener('click', async () => {
      if (!invoke || !isRunning) return;
      await invoke('stop_sorting');
      toast('Arresto richiesto: attendo la fine del file corrente...', 'warn');
    });

    // API Presets & Test
    $('select-api-preset').addEventListener('change', async (e) => {
      const val = e.target.value;
      if (val === '__new__') return;
      const preset = (config.api_presets || []).find((p) => p.name === val);
      if (!preset) return;

      isCreatingApiPreset = false;
      config.active_api_preset = preset.name;
      config.api_url = preset.api_url;
      config.api_key = preset.api_key;
      config.model = preset.model;
      config.timeout_secs = preset.timeout_secs;

      $('input-api-url').value = preset.api_url;
      $('input-api-key').value = preset.api_key;
      $('input-model').value = preset.model;
      $('input-timeout').value = String(preset.timeout_secs);
      $('api-test-banner').hidden = true;

      renderApiPresets();
      await saveCurrentConfig(true);
      toast(`Configurazione API "${preset.name}" caricata.`);
    });

    $('btn-api-preset-new').addEventListener('click', () => {
      isCreatingApiPreset = true;
      $('input-api-preset-name').value = '';
      $('input-api-url').value = '';
      $('input-api-key').value = '';
      $('input-model').value = '';
      $('input-timeout').value = '60';
      $('api-test-banner').hidden = true;
      renderApiPresets();
      $('input-api-preset-name').focus();
    });

    $('btn-api-preset-save').addEventListener('click', async () => {
      if (!invoke || !config) return;
      const apiUrl = $('input-api-url').value.trim();
      const apiKey = $('input-api-key').value;
      const model = $('input-model').value.trim() || 'default';
      const timeoutSecs = Math.max(5, Number($('input-timeout').value) || 60);

      if (!apiUrl) {
        toast("L'URL API non può essere vuoto.", 'crit');
        $('input-api-url').focus();
        return;
      }

      if (isCreatingApiPreset) {
        const name = $('input-api-preset-name').value.trim();
        if (!name) {
          toast('Inserisci un nome per la nuova configurazione API.', 'warn');
          $('input-api-preset-name').focus();
          return;
        }
        const exists = (config.api_presets || []).some(
          (p) => p.name.toLowerCase() === name.toLowerCase()
        );
        if (exists) {
          toast(`Esiste già una configurazione API chiamata "${name}".`, 'crit');
          $('input-api-preset-name').focus();
          return;
        }

        if (!Array.isArray(config.api_presets)) config.api_presets = [];
        config.api_presets.push({
          name,
          api_url: apiUrl,
          api_key: apiKey,
          model,
          timeout_secs: timeoutSecs,
        });
        config.active_api_preset = name;
        config.api_url = apiUrl;
        config.api_key = apiKey;
        config.model = model;
        config.timeout_secs = timeoutSecs;
        isCreatingApiPreset = false;

        const saved = await saveCurrentConfig(true);
        if (saved) {
          renderApiPresets();
          toast(`Configurazione API "${name}" salvata.`);
        }
      } else {
        config.api_url = apiUrl;
        config.api_key = apiKey;
        config.model = model;
        config.timeout_secs = timeoutSecs;

        const active = (config.api_presets || []).find(
          (p) => p.name.toLowerCase() === (config.active_api_preset || '').toLowerCase()
        );
        if (active) {
          active.api_url = apiUrl;
          active.api_key = apiKey;
          active.model = model;
          active.timeout_secs = timeoutSecs;
        }
        const saved = await saveCurrentConfig(true);
        if (saved) {
          renderApiPresets();
          toast(`Configurazione API "${config.active_api_preset}" salvata.`);
        }
      }
    });

    // API Test
    $('btn-test-api').addEventListener('click', runApiTest);
    $('btn-test-api-quick').addEventListener('click', runApiTest);

    // Toggle API key visibility
    $('btn-toggle-key').addEventListener('click', () => {
      const inp = $('input-api-key');
      const isPass = inp.type === 'password';
      inp.type = isPass ? 'text' : 'password';
      $('icon-toggle-key').innerHTML = `<use href="#${isPass ? 'eye-off' : 'eye'}"></use>`;
    });

    // Threshold slider & fallback
    $('input-threshold').addEventListener('input', (e) => {
      const val = Number(e.target.value);
      $('threshold-display').textContent = `${val}%`;
      $('kpi-threshold').textContent = `${val}%`;
      config.threshold = val / 100;
    });
    $('input-fallback').addEventListener('input', (e) => {
      config.fallback_folder = e.target.value.trim() || 'da_rivedere';
      $('kpi-fallback-foot').textContent = `+ fallback: ${config.fallback_folder}`;
    });

    // Categories CRUD
    $('btn-cat-add').addEventListener('click', () => {
      const base = `categoria_${config.categories.length + 1}`;
      config.categories.push({
        name: base,
        description: 'Descrizione degli elementi che appartengono a questa categoria',
      });
      selectedCatIndex = config.categories.length - 1;
      renderCategories();
      $('input-cat-name').focus();
      $('input-cat-name').select();
    });

    $('btn-cat-apply').addEventListener('click', () => {
      const current = config.categories[selectedCatIndex];
      if (!current) return;
      const newName = $('input-cat-name').value.trim();
      const newDesc = $('input-cat-desc').value.trim();
      if (!newName || /[/\\]|\.\./.test(newName)) {
        toast('Nome categoria non valido.', 'crit');
        return;
      }
      current.name = newName;
      current.description = newDesc;
      renderCategories();
      toast(`Categoria "${newName}" aggiornata.`);
    });

    $('btn-cat-delete').addEventListener('click', () => {
      if (config.categories.length <= 1) {
        toast('Deve esistere almeno una categoria.', 'warn');
        return;
      }
      const removed = config.categories.splice(selectedCatIndex, 1)[0];
      selectedCatIndex = Math.max(0, selectedCatIndex - 1);
      renderCategories();
      toast(`Categoria "${removed.name}" rimossa.`, 'warn');
    });

    $('btn-cat-up').addEventListener('click', () => moveCategory(selectedCatIndex, -1));
    $('btn-cat-down').addEventListener('click', () => moveCategory(selectedCatIndex, 1));

    $('input-cat-search').addEventListener('input', (e) => {
      catSearchQuery = e.target.value.trim().toLowerCase();
      renderCategories();
    });

    // Category JSON profiles management
    $('select-cat-profile').addEventListener('change', async (e) => {
      if (!invoke) return;
      try {
        config = await invoke('switch_profile', { profileId: e.target.value });
        selectedCatIndex = 0;
        populateUI();
        await refreshProfilesUI();
        toast(`Profilo "${config.active_category_profile}.json" caricato.`);
      } catch (err) {
        toast(`Errore cambio profilo: ${err}`, 'crit');
        refreshProfilesUI();
      }
    });

    $('btn-open-cat-json').addEventListener('click', async () => {
      if (!invoke || !config) return;
      try {
        const openedPath = await invoke('open_category_json', {
          profileId: config.active_category_profile || 'default',
        });
        toast(`Aperto: ${openedPath}`);
      } catch (err) {
        toast(`Errore apertura JSON: ${err}`, 'crit');
      }
    });

    $('btn-open-cat-dir').addEventListener('click', async () => {
      if (!invoke) return;
      try {
        await invoke('open_categories_folder');
      } catch (err) {
        toast(`Errore apertura cartella: ${err}`, 'crit');
      }
    });

    $('btn-reload-cat-json').addEventListener('click', async () => {
      if (!invoke) return;
      try {
        config = await invoke('reload_active_profile');
        selectedCatIndex = 0;
        populateUI();
        await refreshProfilesUI();
        toast(`Categorie ricaricate da "${config.active_category_profile}.json".`);
      } catch (err) {
        toast(`Errore ricaricamento JSON: ${err}`, 'crit');
      }
    });

    $('btn-new-cat-json').addEventListener('click', () => {
      const box = $('profile-create-box');
      box.hidden = !box.hidden;
      if (!box.hidden) {
        $('input-new-profile-name').value = '';
        $('input-new-profile-name').focus();
      }
    });

    $('btn-create-profile-cancel').addEventListener('click', () => {
      $('profile-create-box').hidden = true;
    });

    const createProfile = async (categoriesToUse) => {
      if (!invoke) return;
      const name = $('input-new-profile-name').value.trim();
      if (!name) {
        toast('Inserisci un nome per il nuovo file JSON.', 'warn');
        $('input-new-profile-name').focus();
        return;
      }
      try {
        config = await invoke('create_profile', { name, categories: categoriesToUse });
        selectedCatIndex = 0;
        $('profile-create-box').hidden = true;
        populateUI();
        await refreshProfilesUI();
        toast(`Creato "${config.active_category_profile}.json".`);
      } catch (err) {
        toast(`Errore creazione JSON: ${err}`, 'crit');
      }
    };

    $('btn-create-profile-copy').addEventListener('click', () => {
      readFormIntoConfig();
      createProfile(config.categories);
    });

    $('btn-create-profile-blank').addEventListener('click', () => {
      createProfile([
        { name: 'categoria_1', description: 'Descrivi cosa appartiene a questa categoria' },
      ]);
    });

    $('btn-import-cat-json').addEventListener('click', async () => {
      if (!invoke || !dialogOpen) return;
      const picked = await dialogOpen({
        directory: false,
        multiple: false,
        filters: [{ name: 'File JSON', extensions: ['json'] }],
        title: 'Importa JSON categorie',
      });
      if (typeof picked === 'string' && picked.length > 0) {
        try {
          config = await invoke('import_profile', { sourcePath: picked });
          selectedCatIndex = 0;
          populateUI();
          await refreshProfilesUI();
          toast(`Importato "${config.active_category_profile}.json".`);
        } catch (err) {
          toast(`Errore importazione JSON: ${err}`, 'crit');
        }
      }
    });

    $('btn-del-cat-json').addEventListener('click', async () => {
      if (!invoke || !config) return;
      const activeId = config.active_category_profile || 'default';
      if (activeId === 'default') {
        toast('Il profilo default.json non può essere eliminato.', 'warn');
        return;
      }
      try {
        config = await invoke('delete_profile', { profileId: activeId });
        selectedCatIndex = 0;
        populateUI();
        await refreshProfilesUI();
        toast(`Profilo "${activeId}.json" eliminato.`, 'warn');
      } catch (err) {
        toast(`Errore eliminazione JSON: ${err}`, 'crit');
      }
    });

    // Extensions add
    const addExtension = () => {
      let ext = $('input-new-ext').value.trim().toLowerCase();
      if (!ext) return;
      if (!ext.startsWith('.')) ext = `.${ext}`;
      if (!/^\.[a-z0-9]+$/.test(ext)) {
        toast('Estensione non valida (es. .jpg, .png).', 'crit');
        return;
      }
      if (!config.valid_extensions.includes(ext)) {
        config.valid_extensions.push(ext);
        renderExtensions();
        refreshScan();
        refreshDedupScan();
        toast(`Estensione ${ext} aggiunta.`);
      }
      $('input-new-ext').value = '';
    };
    $('btn-add-ext').addEventListener('click', addExtension);
    $('input-new-ext').addEventListener('keydown', (e) => {
      if (e.key === 'Enter') addExtension();
    });

    // Reset all defaults
    $('btn-reset-defaults').addEventListener('click', async () => {
      if (!invoke) return;
      try {
        isCreatingApiPreset = false;
        catSearchQuery = '';
        $('input-cat-search').value = '';
        config = await invoke('reset_config');
        selectedCatIndex = 0;
        populateUI();
        await refreshProfilesUI();
        refreshScan();
        refreshDedupScan();
        toast('Configurazione ripristinata ai valori predefiniti.', 'warn');
      } catch (err) {
        toast(`Errore reset: ${err}`, 'crit');
      }
    });

    // Log filters & clear
    document.querySelectorAll('.subtab[data-log-filter]').forEach((btn) => {
      btn.addEventListener('click', () => {
        logFilter = btn.dataset.logFilter;
        document.querySelectorAll('.subtab[data-log-filter]').forEach((b) => {
          b.setAttribute('aria-selected', b === btn ? 'true' : 'false');
        });
        renderLogs();
      });
    });

    $('btn-clear-logs').addEventListener('click', () => {
      logs = [];
      expandedLogIds.clear();
      sessionCounts = {};
      renderLiveCounters();
      renderLogs();
    });

    $('btn-clear-history').addEventListener('click', async () => {
      if (!invoke) return;
      try {
        await invoke('clear_history');
        historyRuns = [];
        expandedHistoryIds.clear();
        expandedHistoryItemIds.clear();
        renderHistory();
        toast('Cronologia smistamenti svuotata.', 'warn');
      } catch (err) {
        toast(`Errore pulizia cronologia: ${err}`, 'crit');
      }
    });

    // Review tab events
    $('btn-review-refresh').addEventListener('click', refreshReview);
    $('btn-review-apply-all').addEventListener('click', () => {
      const decisions = reviewItems
        .map((item) => ({
          file_path: item.file_path,
          target_category: reviewSelections.get(item.file_path) || '',
        }))
        .filter((d) => d.target_category && d.target_category !== (config?.fallback_folder || 'da_rivedere'));
      applyReviewDecisions(decisions);
    });

    // Dedup tab events
    $('btn-dedup-scan').addEventListener('click', () => refreshDedupScan({ resetTelemetry: true }));
    $('input-dedup-dir').addEventListener('change', () => refreshDedupScan({ resetTelemetry: true }));
    $('btn-dedup-use-source').addEventListener('click', () => {
      $('input-dedup-dir').value = $('input-source').value.trim();
      refreshDedupScan({ resetTelemetry: true });
    });
    $('btn-dedup-use-dest').addEventListener('click', () => {
      $('input-dedup-dir').value = $('input-dest').value.trim();
      refreshDedupScan({ resetTelemetry: true });
    });
    $('btn-pick-dedup').addEventListener('click', () => {
      openFolderBrowser('dedup', $('input-dedup-dir').value);
    });
    $('btn-open-dedup').addEventListener('click', async () => {
      if (!invoke) return;
      try {
        await invoke('open_in_explorer', { path: $('input-dedup-dir').value.trim() });
      } catch (err) {
        toast(String(err), 'warn');
      }
    });
    $('btn-dedup-open-folder').addEventListener('click', async () => {
      if (!invoke) return;
      const base = ($('input-dedup-dir').value || '').trim().replace(/[\\/]+$/, '');
      if (!base) {
        toast('Seleziona prima una cartella da analizzare.', 'warn');
        return;
      }
      try {
        await invoke('open_in_explorer', { path: `${base}\\_duplicates` });
      } catch (err) {
        toast(`Cartella _duplicates non ancora presente (${err}).`, 'warn');
      }
    });
    $('toggle-dedup-subfolders').addEventListener('click', () => {
      dedupIncludeSubfolders = !dedupIncludeSubfolders;
      renderDedupToggles();
      refreshDedupScan({ resetTelemetry: true });
    });
    $('toggle-dedup-ai').addEventListener('click', () => {
      dedupUseAi = !dedupUseAi;
      renderDedupToggles();
      updateDedupPreRunEta();
    });
    $('btn-dedup-start').addEventListener('click', async () => {
      if (!invoke || !config || dedupRunning) return;
      const targetDir = $('input-dedup-dir').value.trim();
      if (!targetDir) {
        toast('Inserisci o seleziona una cartella da analizzare.', 'warn');
        return;
      }
      readFormIntoConfig();
      dedupReport = null;
      dedupExactChecks.clear();
      dedupClusterKeepers.clear();
      dedupClusterMoves.clear();
      dedupExcludedClusters.clear();
      dedupExcludedExactGroups.clear();
      dedupPairChoices.clear();
      if ($('dedup-kpi-scanned')) $('dedup-kpi-scanned').textContent = '…';
      if ($('dedup-kpi-scanned-foot')) $('dedup-kpi-scanned-foot').textContent = 'Scansione in corso...';
      if ($('dedup-kpi-exact')) $('dedup-kpi-exact').textContent = '0';
      if ($('dedup-kpi-clusters')) $('dedup-kpi-clusters').textContent = '0';
      if ($('dedup-kpi-selected')) $('dedup-kpi-selected').textContent = '0';
      if ($('dedup-kpi-selected-foot')) $('dedup-kpi-selected-foot').textContent = 'Analisi in corso...';
      if ($('dedup-results-meta')) $('dedup-results-meta').textContent = '';
      if ($('dedup-stage-badge')) $('dedup-stage-badge').textContent = 'IN CORSO';
      $('dedup-s1-val').textContent = '…';
      $('dedup-s2-val').textContent = '…';
      $('dedup-s3-val').textContent = dedupUseAi ? '…' : 'OFF';
      $('dedup-stage-text').textContent = 'Avvio pipeline 3 stadi...';
      $('dedup-stage-pct').textContent = '0%';
      $('dedup-progress-fill').style.width = '0%';
      startDedupElapsedTimer();
      setDedupRunningUI(true);
      try {
        await invoke('start_dedup', {
          config,
          request: {
            target_dir: targetDir,
            include_subfolders: dedupIncludeSubfolders,
            use_ai_arbiter: dedupUseAi,
          },
        });
      } catch (err) {
        stopDedupElapsedTimer('Avvio fallito');
        if ($('dedup-stage-badge')) $('dedup-stage-badge').textContent = 'ERRORE';
        setDedupRunningUI(false);
        toast(`Impossibile avviare analisi duplicati: ${err}`, 'crit');
      }
    });
    $('btn-dedup-stop').addEventListener('click', async () => {
      if (!invoke || !dedupRunning) return;
      await invoke('stop_dedup');
      toast('Interruzione analisi duplicati richiesta...', 'warn');
    });
    $('btn-dedup-clear-cache').addEventListener('click', async () => {
      if (!invoke || dedupRunning) return;
      try {
        await invoke('reset_dedup_cache');
        await refreshDedupScan();
        toast('Cache hash e verdetti duplicati svuotata.', 'warn');
      } catch (err) {
        toast(`Errore reset cache: ${err}`, 'crit');
      }
    });
    setupDedupSmoothWheel();
    $('btn-dedup-move-selected').addEventListener('click', moveSelectedDuplicates);

    $('lightbox-close').addEventListener('click', closeLightbox);
    $('lightbox-modal').addEventListener('click', (e) => {
      if (e.target === $('lightbox-modal')) closeLightbox();
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && !$('lightbox-modal').hidden) {
        closeLightbox();
      }
    });
  }

  function setupDedupSmoothWheel() {
    const dedupScreen = document.querySelector('section.screen[data-screen="dedup"]');
    if (!dedupScreen) return;
    dedupScreen.addEventListener(
      'wheel',
      (e) => {
        if (e.ctrlKey || e.metaKey || e.shiftKey) return;
        if (e.target && e.target.closest('select, textarea, input, .modal')) return;
        if (Math.abs(e.deltaY) < Math.abs(e.deltaX)) return;
        const rawPx = e.deltaMode === 1 ? e.deltaY * 16 : e.deltaMode === 2 ? e.deltaY * 120 : e.deltaY;
        if (rawPx === 0) return;
        const absRaw = Math.abs(rawPx);
        const step = absRaw >= 40
          ? Math.sign(rawPx) * Math.min(Math.max(absRaw * 0.42, 42), 72)
          : rawPx * 0.65;
        e.preventDefault();
        window.scrollBy({ top: step, left: 0, behavior: 'auto' });
      },
      { passive: false }
    );
  }

  function renderDedupToggles() {
    const subBtn = $('toggle-dedup-subfolders');
    const subLbl = $('toggle-dedup-subfolders-state');
    if (subBtn && subLbl) {
      subBtn.setAttribute('aria-checked', dedupIncludeSubfolders ? 'true' : 'false');
      subLbl.textContent = dedupIncludeSubfolders ? 'ON' : 'OFF';
    }
    const aiBtn = $('toggle-dedup-ai');
    const aiLbl = $('toggle-dedup-ai-state');
    if (aiBtn && aiLbl) {
      aiBtn.setAttribute('aria-checked', dedupUseAi ? 'true' : 'false');
      aiLbl.textContent = dedupUseAi ? 'ON' : 'OFF';
    }
  }

  function setDedupRunningUI(running) {
    dedupRunning = running;
    $('btn-dedup-start').disabled = running;
    $('btn-dedup-stop').disabled = !running;
    $('btn-dedup-scan').disabled = running;
    $('btn-dedup-clear-cache').disabled = running;
    $('input-dedup-dir').disabled = running;
    $('btn-pick-dedup').disabled = running;
  }

  function estimateDedupSeconds(scanSummary) {
    if (!scanSummary || !scanSummary.dir_exists || scanSummary.valid_count < 2) return 0;
    const valid = scanSummary.valid_count;
    const cached = Math.min(valid, scanSummary.cached_count || 0);
    const uncached = Math.max(0, valid - cached);
    const rates = loadDedupRates();
    const estAiPairs = dedupUseAi ? Math.min(Math.max(1, Math.round(valid * 0.12)), 40) : 0;
    return uncached * rates.hashSecPerUncached + cached * 0.004 + estAiPairs * rates.aiSecPerPair;
  }

  function updateDedupPreRunEta() {
    const badge = $('dedup-eta-badge');
    const estSecs = estimateDedupSeconds(lastDedupScan);
    dedupPreRunEstMs = estSecs * 1000;
    if (dedupRunning) return;
    if (!lastDedupScan || !lastDedupScan.dir_exists || lastDedupScan.valid_count < 2) {
      if (badge) badge.textContent = 'Stima: —';
      if ($('dedup-elapsed-meta') && dedupRunStartMs == null) {
        $('dedup-elapsed-meta').textContent = 'In attesa';
      }
      return;
    }
    const label = formatEtaDuration(estSecs);
    if (badge) badge.textContent = `Stima: ${label}`;
    if ($('dedup-elapsed-meta') && dedupRunStartMs == null) {
      $('dedup-elapsed-meta').textContent = `Previsti ${label}`;
    }
  }

  function updateDedupLiveEta() {
    if (!dedupRunning || dedupRunStartMs == null) return;
    const badge = $('dedup-eta-badge');
    if (
      dedupCurrentStage === 3 &&
      dedupStage3StartMs != null &&
      dedupStage3Current >= 1 &&
      dedupStage3Total > 0
    ) {
      const stageElapsed = Math.max(0, performance.now() - dedupStage3StartMs);
      const remMs = (stageElapsed / dedupStage3Current) * Math.max(0, dedupStage3Total - dedupStage3Current);
      const lbl = formatEtaDuration(remMs / 1000);
      if (badge) badge.textContent = remMs > 0 ? `Restanti: ${lbl}` : 'Finalizzazione...';
      if ($('dedup-elapsed-meta')) $('dedup-elapsed-meta').textContent = remMs > 0 ? `${lbl} rim.` : 'Finalizzazione';
      return;
    }
    if (dedupPreRunEstMs > 0) {
      const elapsedMs = Math.max(0, performance.now() - dedupRunStartMs);
      const remMs = Math.max(0, dedupPreRunEstMs - elapsedMs);
      if (badge) {
        badge.textContent =
          remMs > 0 ? `Restanti: ${formatEtaDuration(remMs / 1000)}` : `Stadio ${dedupCurrentStage || 1} in corso...`;
      }
    }
  }

  function resetDedupTelemetry() {
    if (dedupRunning) return;
    dedupCurrentStage = 0;
    dedupStage3StartMs = null;
    dedupStage3Current = 0;
    dedupStage3Total = 0;
    const box = $('dedup-elapsed-time')?.parentElement;
    if (box) box.classList.remove('is-running');
    if ($('dedup-elapsed-time')) $('dedup-elapsed-time').textContent = '00:00.0';
    if ($('dedup-stage-badge')) $('dedup-stage-badge').textContent = 'PRONTO';
    if ($('dedup-stage-text')) $('dedup-stage-text').textContent = "Pronto per l'analisi duplicati";
    if ($('dedup-stage-pct')) $('dedup-stage-pct').textContent = '0%';
    if ($('dedup-progress-fill')) $('dedup-progress-fill').style.width = '0%';
    if ($('dedup-s1-val')) $('dedup-s1-val').textContent = '—';
    if ($('dedup-s1-meta')) $('dedup-s1-meta').textContent = 'Dimensione + byte';
    if ($('dedup-s2-val')) $('dedup-s2-val').textContent = '—';
    if ($('dedup-s2-meta')) $('dedup-s2-meta').textContent = 'Vicine ≤22 · Lontane ≤12';
    if ($('dedup-s3-val')) $('dedup-s3-val').textContent = '—';
    if ($('dedup-s3-meta')) $('dedup-s3-meta').textContent = 'Cluster + migliore';
  }

  async function refreshDedupScan(options = {}) {
    if (!invoke || !config) return;
    if (options && options.resetTelemetry && !dedupRunning) {
      resetDedupTelemetry();
    }
    readFormIntoConfig();
    const targetDir = ($('input-dedup-dir')?.value || '').trim();
    if (!targetDir) {
      lastDedupScan = null;
      if (!dedupRunning) {
        if ($('dedup-kpi-scanned')) $('dedup-kpi-scanned').textContent = '0';
        if ($('dedup-kpi-scanned-foot')) $('dedup-kpi-scanned-foot').textContent = 'Seleziona una cartella';
      }
      if ($('dedup-dir-status-hint')) $('dedup-dir-status-hint').textContent = '';
      updateDedupPreRunEta();
      return;
    }
    try {
      const summary = await invoke('scan_dedup_dir', {
        config,
        targetDir,
        includeSubfolders: dedupIncludeSubfolders,
      });
      lastDedupScan = summary;
      if (!dedupRunning) {
        if ($('dedup-kpi-scanned')) $('dedup-kpi-scanned').textContent = String(summary.valid_count || 0);
        if (!summary.dir_exists) {
          if ($('dedup-dir-status-hint')) $('dedup-dir-status-hint').textContent = 'CARTELLA NON TROVATA';
          if ($('dedup-kpi-scanned-foot')) $('dedup-kpi-scanned-foot').textContent = 'Percorso inesistente';
        } else {
          const cached = summary.cached_count || 0;
          const cachedTag = cached > 0 ? ` · ${cached} in cache` : '';
          if ($('dedup-dir-status-hint')) {
            $('dedup-dir-status-hint').textContent = `${summary.valid_count} immagini valide su ${summary.total_files} file`;
          }
          if ($('dedup-kpi-scanned-foot')) {
            $('dedup-kpi-scanned-foot').textContent = `${summary.ignored_count} ignorati${cachedTag}`;
          }
        }
      }
      updateDedupPreRunEta();
    } catch (err) {
      toast(`Errore scansione duplicati: ${err}`, 'crit');
    }
  }

  function startDedupElapsedTimer() {
    if (dedupElapsedTimer) {
      clearInterval(dedupElapsedTimer);
      dedupElapsedTimer = null;
    }
    dedupRunStartMs = performance.now();
    dedupCurrentStage = 1;
    dedupStage3StartMs = null;
    dedupStage3Current = 0;
    dedupStage3Total = 0;
    const box = $('dedup-elapsed-time')?.parentElement;
    if (box) box.classList.add('is-running');
    if ($('dedup-elapsed-time')) $('dedup-elapsed-time').textContent = '00:00.0';
    if ($('dedup-elapsed-meta')) $('dedup-elapsed-meta').textContent = 'Analisi in corso...';
    updateDedupLiveEta();
    dedupElapsedTimer = setInterval(() => {
      if (dedupRunStartMs != null && $('dedup-elapsed-time')) {
        $('dedup-elapsed-time').textContent = formatElapsed(performance.now() - dedupRunStartMs);
        updateDedupLiveEta();
      }
    }, 100);
  }

  function stopDedupElapsedTimer(metaText) {
    if (dedupElapsedTimer) {
      clearInterval(dedupElapsedTimer);
      dedupElapsedTimer = null;
    }
    const box = $('dedup-elapsed-time')?.parentElement;
    if (box) box.classList.remove('is-running');
    if (dedupRunStartMs != null && $('dedup-elapsed-time')) {
      $('dedup-elapsed-time').textContent = formatElapsed(performance.now() - dedupRunStartMs);
    }
    dedupRunStartMs = null;
    dedupCurrentStage = 0;
    dedupStage3StartMs = null;
    if ($('dedup-elapsed-meta')) {
      $('dedup-elapsed-meta').textContent = metaText || 'Completato';
    }
  }

  function handleDedupEvent(ev) {
    if (!ev) return;
    switch (ev.kind) {
      case 'stage': {
        dedupCurrentStage = ev.stage || 1;
        if (dedupCurrentStage === 3) {
          if (ev.current === 0 || dedupStage3StartMs == null) {
            dedupStage3StartMs = performance.now();
          }
          dedupStage3Current = ev.current || 0;
          dedupStage3Total = ev.total || 0;
        }
        const pct = ev.total > 0 ? Math.min(100, Math.round((ev.current / ev.total) * 100)) : ev.stage === 1 ? 15 : 50;
        if ($('dedup-stage-badge')) $('dedup-stage-badge').textContent = `STADIO ${ev.stage} / 3`;
        $('dedup-stage-text').textContent = `[Stadio ${ev.stage}] ${ev.title} — ${ev.detail}`;
        $('dedup-stage-pct').textContent = `${pct}%`;
        $('dedup-progress-fill').style.width = `${pct}%`;
        updateDedupLiveEta();
        break;
      }
      case 'finished': {
        setDedupRunningUI(false);
        dedupReport = ev.report;
        initDedupDefaultsFromReport(dedupReport);
        renderDedupStats(dedupReport);
        renderDedupResults();
        $('dedup-stage-pct').textContent = '100%';
        $('dedup-progress-fill').style.width = '100%';
        const s = dedupReport.stats;
        if (!dedupReport.cancelled && s) {
          const prev = loadDedupRates();
          const next = { ...prev };
          if ((s.stage2_dhash_computed || 0) >= 3 && (s.stage2_ms || 0) > 0) {
            next.hashSecPerUncached = s.stage2_ms / 1000 / s.stage2_dhash_computed;
          }
          if ((s.stage3_ai_evaluated || 0) >= 1 && (s.stage3_ms || 0) > 0) {
            next.aiSecPerPair = s.stage3_ms / 1000 / s.stage3_ai_evaluated;
          }
          saveDedupRates(next);
        }
        if ($('dedup-eta-badge')) {
          $('dedup-eta-badge').textContent = dedupReport.cancelled ? 'Interrotto' : 'Completato';
        }
        const clusterCount = (dedupReport.clusters || []).length;
        const clusterDupCount = (dedupReport.clusters || []).reduce((acc, cl) => acc + (cl.duplicates || []).length, 0);
        const msg = dedupReport.cancelled
          ? 'Analisi duplicati interrotta (risultati parziali).'
          : `Completato in ${(s.total_ms / 1000).toFixed(2)}s: ${s.stage1_exact_duplicates} esatti, ${clusterCount} cluster (${clusterDupCount} duplicati).`;
        if ($('dedup-stage-badge')) {
          $('dedup-stage-badge').textContent = dedupReport.cancelled ? 'INTERROTTO' : 'COMPLETATO';
        }
        stopDedupElapsedTimer(`${dedupReport.total_scanned || 0} file elaborati`);
        $('dedup-stage-text').textContent = msg;
        toast(msg, dedupReport.cancelled || s.stage3_errors > 0 ? 'warn' : 'ok');
        break;
      }
      case 'error': {
        setDedupRunningUI(false);
        if ($('dedup-eta-badge')) $('dedup-eta-badge').textContent = 'Errore';
        stopDedupElapsedTimer(`Errore: ${ev.message}`);
        if ($('dedup-stage-badge')) $('dedup-stage-badge').textContent = 'ERRORE';
        $('dedup-stage-text').textContent = `Errore: ${ev.message}`;
        toast(`Errore analisi duplicati: ${ev.message}`, 'crit');
        break;
      }
    }
  }

  function defaultChoiceForPair(pair) {
    if (pair.kind === 'ai_different' || pair.kind === 'ai_error_fallback' || pair.kind === 'ambiguous_pending') {
      return 'keep_both';
    }
    if (pair.preferred_file === 'A') return 'keep_a';
    if (pair.preferred_file === 'B') return 'keep_b';
    return 'keep_both';
  }

  function initDedupDefaultsFromReport(report) {
    dedupExactChecks.clear();
    dedupClusterKeepers.clear();
    dedupClusterMoves.clear();
    dedupExcludedClusters.clear();
    dedupExcludedExactGroups.clear();
    dedupPairChoices.clear();
    if (!report) return;
    (report.exact_groups || []).forEach((grp) => {
      (grp.duplicates || []).forEach((d) => dedupExactChecks.add(d.path));
    });
    (report.clusters || []).forEach((cl) => {
      if (cl.best && cl.best.path) {
        dedupClusterKeepers.set(cl.id, cl.best.path);
      }
      (cl.duplicates || []).forEach((d) => dedupClusterMoves.add(d.path));
    });
    (report.similar_pairs || []).forEach((pair) => {
      dedupPairChoices.set(pair.id, defaultChoiceForPair(pair));
    });
  }

  function collectSelectedDuplicatePaths() {
    if (!dedupReport) return [];
    const out = new Set();
    dedupExactChecks.forEach((p) => out.add(p));
    dedupClusterMoves.forEach((p) => out.add(p));
    (dedupReport.similar_pairs || []).forEach((pair) => {
      const choice = dedupPairChoices.get(pair.id) || 'keep_both';
      if (choice === 'keep_a') {
        out.add(pair.file_b.path);
      } else if (choice === 'keep_b') {
        out.add(pair.file_a.path);
      }
    });
    return Array.from(out);
  }

  function updateDedupSelectionSummary() {
    const selected = collectSelectedDuplicatePaths();
    $('dedup-selected-summary').textContent = `${selected.length} file selezionati per _duplicates\\`;
    $('btn-dedup-move-selected').disabled = dedupRunning || selected.length === 0;
    if ($('dedup-kpi-selected')) {
      $('dedup-kpi-selected').textContent = String(selected.length);
    }
    if ($('dedup-kpi-selected-foot')) {
      const exclCount = dedupExcludedClusters.size + dedupExcludedExactGroups.size;
      if (exclCount > 0) {
        $('dedup-kpi-selected-foot').textContent = `${exclCount} gruppi/cluster esclusi`;
      } else if (selected.length > 0) {
        $('dedup-kpi-selected-foot').textContent = 'Pronti per spostamento';
      } else {
        $('dedup-kpi-selected-foot').textContent = 'Nessun file selezionato';
      }
    }
  }

  function renderDedupStats(report) {
    if (!report) return;
    const s = report.stats || {};
    const clusterCount = (report.clusters || []).length;
    const clusterDups = (report.clusters || []).reduce((acc, cl) => acc + (cl.duplicates || []).length, 0);

    if ($('dedup-kpi-scanned')) {
      $('dedup-kpi-scanned').textContent = String(report.total_scanned || 0);
    }
    if ($('dedup-kpi-scanned-foot')) {
      const errCnt = (report.errors || []).length;
      $('dedup-kpi-scanned-foot').textContent = errCnt > 0
        ? `${errCnt} avvisi / errori decodifica`
        : 'Analisi completata';
    }
    if ($('dedup-kpi-exact')) {
      $('dedup-kpi-exact').textContent = String(s.stage1_exact_duplicates || 0);
    }
    if ($('dedup-kpi-exact-foot')) {
      $('dedup-kpi-exact-foot').textContent = `${s.stage1_exact_groups || 0} gruppi · Stadio 1 BLAKE3`;
    }
    if ($('dedup-kpi-clusters')) {
      $('dedup-kpi-clusters').textContent = String(clusterCount);
    }
    if ($('dedup-kpi-clusters-foot')) {
      $('dedup-kpi-clusters-foot').textContent = `${clusterDups} copie · 1 migliore per cluster`;
    }

    $('dedup-s1-val').textContent = `${s.stage1_exact_duplicates || 0} dup (${s.stage1_exact_groups || 0} grp)`;
    $('dedup-s1-meta').textContent = `${s.stage1_ms || 0}ms · hash ${s.stage1_hashed_files || 0} (cache ${s.stage1_cache_hits || 0})`;

    $('dedup-s2-val').textContent = `${s.stage2_visual_pairs || 0} visivi · ${s.stage2_ambiguous_pairs || 0} amb.`;
    const colRej = s.stage2_color_rejected ? ` · colore scart. ${s.stage2_color_rejected}` : '';
    $('dedup-s2-meta').textContent = `${s.stage2_ms || 0}ms · calc ${s.stage2_dhash_computed || 0} (cache ${s.stage2_cache_hits || 0})${colRej}`;

    $('dedup-s3-val').textContent = `${clusterCount} cluster (${clusterDups} copie)`;
    $('dedup-s3-meta').textContent = `${s.stage3_ms || 0}ms · AI ${s.stage3_ai_evaluated || 0} (cache ${s.stage3_cache_hits || 0}, skip ${s.stage3_transitive_skipped || 0}, err ${s.stage3_errors || 0})`;

    const totalHits = (s.stage1_exact_duplicates || 0) + clusterDups + (report.similar_pairs || []).filter((p) => p.kind !== 'ai_different').length;
    $('tab-dedup-count').textContent = String(totalHits);
    updateDedupSelectionSummary();
  }

  function attachDedupThumb(btn, filePath, filename, observer) {
    btn.title = `Clicca per ingrandire (${filePath})`;
    const cacheKey = dedupThumbKey(filePath);
    if (thumbCache.has(cacheKey)) {
      renderThumbImage(btn, thumbCache.get(cacheKey), filename);
    } else {
      btn.innerHTML = `<div class="fb-thumb-placeholder"><svg class="i"><use href="#image"></use></svg><span class="fb-thumb-status">CARICO...</span></div>`;
      btn.dataset.dedupPath = filePath;
      btn.dataset.dedupName = filename;
      observer.observe(btn);
    }
    btn.addEventListener('click', () => openLightbox(filePath, filename));
  }

  async function moveDuplicatePaths(paths) {
    if (!invoke || !dedupReport) return;
    if (!paths || paths.length === 0) {
      toast('Nessun duplicato selezionato da spostare.', 'warn');
      return;
    }
    try {
      const res = await invoke('move_duplicates', {
        targetDir: dedupReport.target_dir,
        filePaths: paths,
      });
      if (res.errors && res.errors.length > 0) {
        toast(`Spostati ${res.moved}, errori: ${res.errors.length} (${res.errors[0]})`, 'crit');
      } else {
        toast(`${res.moved} file spostati in _duplicates\\ (saltati ${res.skipped}).`);
      }
      const movedSet = new Set(paths.map((p) => p.toLowerCase()));
      dedupReport.exact_groups = (dedupReport.exact_groups || [])
        .map((g) => ({
          ...g,
          duplicates: (g.duplicates || []).filter((d) => !movedSet.has(d.path.toLowerCase())),
        }))
        .filter((g) => g.duplicates.length > 0);
      dedupReport.clusters = (dedupReport.clusters || [])
        .map((cl) => {
          const remMembers = (cl.members || []).filter((m) => !movedSet.has(m.file.path.toLowerCase()));
          if (remMembers.length < 2) return null;
          let keeper = dedupClusterKeepers.get(cl.id) || cl.best.path;
          if (!remMembers.some((m) => m.file.path.toLowerCase() === keeper.toLowerCase())) {
            keeper = remMembers[0].file.path;
            dedupClusterKeepers.set(cl.id, keeper);
            dedupClusterMoves.delete(keeper);
          }
          const keeperObj = remMembers.find((m) => m.file.path.toLowerCase() === keeper.toLowerCase()) || remMembers[0];
          const remainingDups = remMembers.filter((m) => m.file.path !== keeperObj.file.path).map((m) => m.file);
          return {
            ...cl,
            best: keeperObj.file,
            duplicates: remainingDups,
            members: remMembers,
          };
        })
        .filter(Boolean);
      dedupReport.similar_pairs = (dedupReport.similar_pairs || []).filter(
        (pair) => !movedSet.has(pair.file_a.path.toLowerCase()) && !movedSet.has(pair.file_b.path.toLowerCase())
      );
      movedSet.forEach((lp) => {
        for (const p of Array.from(dedupExactChecks)) {
          if (p.toLowerCase() === lp) dedupExactChecks.delete(p);
        }
        for (const p of Array.from(dedupClusterMoves)) {
          if (p.toLowerCase() === lp) dedupClusterMoves.delete(p);
        }
      });
      const activeGroupKeys = new Set((dedupReport.exact_groups || []).map((g) => g.blake3));
      for (const k of Array.from(dedupExcludedExactGroups)) {
        if (!activeGroupKeys.has(k)) dedupExcludedExactGroups.delete(k);
      }
      const activeClusterIds = new Set((dedupReport.clusters || []).map((c) => c.id));
      for (const cid of Array.from(dedupExcludedClusters)) {
        if (!activeClusterIds.has(cid)) dedupExcludedClusters.delete(cid);
      }
      renderDedupStats(dedupReport);
      renderDedupResults();
      refreshReview();
      refreshScan();
      refreshDedupScan();
    } catch (err) {
      toast(`Errore spostamento in _duplicates: ${err}`, 'crit');
    }
  }

  async function moveSelectedDuplicates() {
    await moveDuplicatePaths(collectSelectedDuplicatePaths());
  }

  function renderDedupResults() {
    if (dedupObserver) {
      dedupObserver.disconnect();
      dedupObserver = null;
    }
    dedupGen += 1;
    const gen = dedupGen;
    const host = $('dedup-results-list');
    const hadResults = host.querySelector('.dedup-group-card, .dedup-pair-card') !== null;
    const prevScrollY = window.scrollY;

    if (!dedupReport) {
      if ($('dedup-results-meta')) $('dedup-results-meta').textContent = '';
      updateDedupSelectionSummary();
      return;
    }

    const exactGroups = dedupReport.exact_groups || [];
    const clusters = dedupReport.clusters || [];
    const pairs = (dedupReport.similar_pairs || []).filter((pair) => pair.kind !== 'ai_different');

    if ($('dedup-results-meta')) {
      const parts = [];
      if (exactGroups.length > 0) parts.push(`${exactGroups.length} gruppi esatti`);
      if (clusters.length > 0) parts.push(`${clusters.length} cluster`);
      if (pairs.length > 0) parts.push(`${pairs.length} coppie`);
      $('dedup-results-meta').textContent = parts.length > 0 ? parts.join(' · ') : 'Nessun duplicato trovato';
    }

    if (exactGroups.length === 0 && clusters.length === 0 && pairs.length === 0) {
      host.innerHTML = `
        <div class="empty-state">
          <svg class="i" style="width: 28px; height: 28px; color: var(--turquoise);"><use href="#circle-check"></use></svg>
          <div class="hint" style="margin: 0;">Nessun duplicato trovato (${dedupReport.total_scanned} file scansionati).</div>
        </div>
      `;
      updateDedupSelectionSummary();
      return;
    }

    host.innerHTML = '';
    const observer = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (!entry.isIntersecting) return;
          observer.unobserve(entry.target);
          const filePath = entry.target.dataset.dedupPath;
          const fileName = entry.target.dataset.dedupName;
          if (!filePath || gen !== dedupGen) return;
          const cacheKey = dedupThumbKey(filePath);
          if (thumbCache.has(cacheKey)) {
            renderThumbImage(entry.target, thumbCache.get(cacheKey), fileName);
            return;
          }
          invoke('get_image_thumbnail', { path: filePath, maxSize: DEDUP_THUMB_SIZE })
            .then((dataUrl) => {
              if (thumbCache.size >= 200) {
                const oldestKey = thumbCache.keys().next().value;
                if (oldestKey !== undefined) thumbCache.delete(oldestKey);
              }
              thumbCache.set(cacheKey, dataUrl);
              if (gen === dedupGen) renderThumbImage(entry.target, dataUrl, fileName);
            })
            .catch(() => {
              if (gen === dedupGen) {
                const lbl = entry.target.querySelector('.fb-thumb-status');
                if (lbl) lbl.textContent = 'NO PREVIEW';
              }
            });
        });
      },
      { root: null, rootMargin: '300px' }
    );
    dedupObserver = observer;

    exactGroups.forEach((grp) => {
      const isExcluded = dedupExcludedExactGroups.has(grp.blake3);
      const card = document.createElement('div');
      card.className = 'dedup-group-card' + (isExcluded ? ' is-excluded' : '');

      const head = document.createElement('div');
      head.className = 'dedup-group-head';
      head.innerHTML = `
        <div class="row-wrap">
          <span class="badge ${isExcluded ? 'badge--muted' : 'badge--ok'}">${isExcluded ? 'ESCLUSO · MANTIENI TUTTE' : 'DUPLICATI ESATTI (BLAKE3)'}</span>
          <span class="small-tag mono">${formatBytes(grp.size_bytes)} · ${grp.duplicates.length} copie</span>
        </div>
        <div class="row-wrap">
          <span class="small-tag mono">${grp.blake3.slice(0, 16)}…</span>
          <button type="button" class="btn btn--sm ${isExcluded ? 'btn--active' : 'btn--muted'}">${isExcluded ? 'Ripristina gruppo' : 'Escludi gruppo'}</button>
        </div>
      `;
      head.querySelector('button').addEventListener('click', () => {
        if (dedupExcludedExactGroups.has(grp.blake3)) {
          dedupExcludedExactGroups.delete(grp.blake3);
          (grp.duplicates || []).forEach((d) => dedupExactChecks.add(d.path));
        } else {
          dedupExcludedExactGroups.add(grp.blake3);
          (grp.duplicates || []).forEach((d) => dedupExactChecks.delete(d.path));
        }
        renderDedupResults();
      });
      card.appendChild(head);

      const grid = document.createElement('div');
      grid.className = 'dedup-members-grid';

      const renderFileTile = (meta, isCanonical) => {
        const isChecked = !isCanonical && !isExcluded && dedupExactChecks.has(meta.path);
        const tile = document.createElement('div');
        tile.className = 'dedup-member-tile'
          + (isCanonical ? ' is-canonical' : '')
          + (isChecked ? ' is-marked-move' : '')
          + (isExcluded ? ' is-disabled' : '');

        const top = document.createElement('div');
        top.className = 'dedup-tile-top';
        if (isCanonical) {
          const keepBadge = document.createElement('span');
          keepBadge.className = 'badge badge--ok';
          keepBadge.textContent = isExcluded ? 'MANTENUTA' : 'CANONICO ★';
          top.appendChild(keepBadge);
        } else {
          const lbl = document.createElement('label');
          lbl.className = 'dedup-tile-check-label';
          const chk = document.createElement('input');
          chk.type = 'checkbox';
          chk.className = 'dedup-check';
          chk.disabled = isExcluded;
          chk.checked = isChecked;
          chk.addEventListener('change', (e) => {
            if (e.target.checked) {
              dedupExactChecks.add(meta.path);
              tile.classList.add('is-marked-move');
            } else {
              dedupExactChecks.delete(meta.path);
              tile.classList.remove('is-marked-move');
            }
            updateDedupSelectionSummary();
          });
          lbl.appendChild(chk);
          lbl.appendChild(document.createTextNode('Sposta'));
          top.appendChild(lbl);
        }
        tile.appendChild(top);

        const tBtn = document.createElement('button');
        tBtn.type = 'button';
        tBtn.className = 'dedup-tile-thumb';
        attachDedupThumb(tBtn, meta.path, meta.filename, observer);
        tile.appendChild(tBtn);

        const info = document.createElement('div');
        info.className = 'dedup-tile-meta';
        info.innerHTML = `<div class="review-filename"></div><div class="small-tag mono"></div>`;
        const nameEl = info.querySelector('.review-filename');
        nameEl.textContent = meta.filename;
        nameEl.title = meta.filename;
        const pathEl = info.querySelector('.small-tag');
        pathEl.textContent = meta.path;
        pathEl.title = meta.path;
        tile.appendChild(info);

        const actions = document.createElement('div');
        actions.className = 'dedup-tile-actions';
        const copyBtn = document.createElement('button');
        copyBtn.type = 'button';
        copyBtn.className = 'btn btn--sm btn--muted btn-copy-inline';
        copyBtn.title = `Copia nome (${meta.filename})`;
        copyBtn.innerHTML = '<svg class="i"><use href="#copy"></use></svg>';
        copyBtn.addEventListener('click', () => copyTextToClipboard(meta.filename));
        const revBtn = document.createElement('button');
        revBtn.type = 'button';
        revBtn.className = 'btn btn--sm btn--muted btn-copy-inline';
        revBtn.title = 'Mostra in Esplora File';
        revBtn.innerHTML = '<svg class="i"><use href="#folder"></use></svg>';
        revBtn.addEventListener('click', () => invoke('reveal_in_explorer', { path: meta.path }));
        actions.appendChild(copyBtn);
        actions.appendChild(revBtn);

        if (!isCanonical) {
          const moveOneBtn = document.createElement('button');
          moveOneBtn.type = 'button';
          moveOneBtn.className = 'btn btn--sm btn--active';
          moveOneBtn.textContent = 'Sposta';
          moveOneBtn.disabled = isExcluded;
          moveOneBtn.addEventListener('click', () => moveDuplicatePaths([meta.path]));
          actions.appendChild(moveOneBtn);
        }

        tile.appendChild(actions);
        return tile;
      };

      grid.appendChild(renderFileTile(grp.canonical, true));
      grp.duplicates.forEach((d) => grid.appendChild(renderFileTile(d, false)));
      card.appendChild(grid);
      host.appendChild(card);
    });

    clusters.forEach((cl) => {
      const isExcluded = dedupExcludedClusters.has(cl.id);
      const card = document.createElement('div');
      card.className = 'dedup-group-card is-cluster' + (isExcluded ? ' is-excluded' : '');
      const activeKeeper = dedupClusterKeepers.get(cl.id) || cl.best.path;

      const head = document.createElement('div');
      head.className = 'dedup-group-head';
      head.innerHTML = `
        <div class="row-wrap">
          <span class="badge ${isExcluded ? 'badge--muted' : 'badge--warn'}">${isExcluded ? `ESCLUSO · MANTIENI TUTTE (${(cl.members || []).length} FOTO)` : `CLUSTER VISIVO / RAFFICA · ${(cl.members || []).length} FOTO`}</span>
          <span class="small-tag mono">${isExcluded ? 'Nessun file verrà spostato' : `1 migliore mantenuta · ${Math.max(0, (cl.members || []).length - 1)} copie`}</span>
        </div>
        <div class="row-wrap">
          <span class="small-tag"></span>
          <button type="button" class="btn btn--sm ${isExcluded ? 'btn--active' : 'btn--muted'}">${isExcluded ? 'Ripristina cluster' : 'Escludi cluster'}</button>
        </div>
      `;
      head.querySelectorAll('.small-tag')[1].textContent = cl.reason;
      head.querySelector('button').addEventListener('click', () => {
        if (dedupExcludedClusters.has(cl.id)) {
          dedupExcludedClusters.delete(cl.id);
          const keeperLower = (dedupClusterKeepers.get(cl.id) || cl.best.path).toLowerCase();
          (cl.members || []).forEach((m) => {
            if (m.file.path.toLowerCase() === keeperLower) dedupClusterMoves.delete(m.file.path);
            else dedupClusterMoves.add(m.file.path);
          });
        } else {
          dedupExcludedClusters.add(cl.id);
          (cl.members || []).forEach((m) => dedupClusterMoves.delete(m.file.path));
        }
        renderDedupResults();
      });
      card.appendChild(head);

      const grid = document.createElement('div');
      grid.className = 'dedup-members-grid';

      (cl.members || []).forEach((member) => {
        const meta = member.file;
        const isKeeper = meta.path.toLowerCase() === activeKeeper.toLowerCase();
        const isChecked = !isKeeper && !isExcluded && dedupClusterMoves.has(meta.path);
        const tile = document.createElement('div');
        tile.className = 'dedup-member-tile'
          + (isKeeper ? ' is-canonical' : '')
          + (isChecked ? ' is-marked-move' : '')
          + (isExcluded ? ' is-disabled' : '');

        const top = document.createElement('div');
        top.className = 'dedup-tile-top';
        if (isKeeper) {
          const keepBadge = document.createElement('span');
          keepBadge.className = 'badge badge--ok';
          keepBadge.textContent = isExcluded ? 'MANTENUTA' : 'MANTENUTA ★';
          top.appendChild(keepBadge);
        } else {
          const lbl = document.createElement('label');
          lbl.className = 'dedup-tile-check-label';
          const chk = document.createElement('input');
          chk.type = 'checkbox';
          chk.className = 'dedup-check';
          chk.disabled = isExcluded;
          chk.checked = isChecked;
          chk.addEventListener('change', (e) => {
            if (e.target.checked) {
              dedupClusterMoves.add(meta.path);
              tile.classList.add('is-marked-move');
            } else {
              dedupClusterMoves.delete(meta.path);
              tile.classList.remove('is-marked-move');
            }
            updateDedupSelectionSummary();
          });
          lbl.appendChild(chk);
          lbl.appendChild(document.createTextNode('Sposta'));
          top.appendChild(lbl);
        }
        const scoreStr = `${Math.round((member.total_score || 0) * 100)}%`;
        const aiStr = member.ai_score != null ? ` · AI ${Math.round(member.ai_score * 100)}%` : '';
        const scoreBadge = document.createElement('span');
        scoreBadge.className = 'dedup-score-badge';
        scoreBadge.textContent = `${scoreStr}${aiStr}`;
        top.appendChild(scoreBadge);
        tile.appendChild(top);

        const tBtn = document.createElement('button');
        tBtn.type = 'button';
        tBtn.className = 'dedup-tile-thumb';
        attachDedupThumb(tBtn, meta.path, meta.filename, observer);
        tile.appendChild(tBtn);

        const info = document.createElement('div');
        info.className = 'dedup-tile-meta';
        const resStr = meta.width && meta.height ? `${meta.width}×${meta.height}` : 'res. n/d';
        const catStr = meta.category ? ` · ${meta.category}` : '';
        info.innerHTML = `
          <div class="review-filename"></div>
          <div class="small-tag mono">${resStr} · ${formatBytes(meta.size_bytes)}${catStr}</div>
        `;
        const nameEl = info.querySelector('.review-filename');
        nameEl.textContent = meta.filename;
        nameEl.title = meta.filename;
        tile.appendChild(info);

        const actions = document.createElement('div');
        actions.className = 'dedup-tile-actions';
        if (!isKeeper) {
          const keepBtn = document.createElement('button');
          keepBtn.type = 'button';
          keepBtn.className = 'btn btn--sm';
          keepBtn.textContent = 'Tieni questa';
          keepBtn.disabled = isExcluded;
          keepBtn.addEventListener('click', () => {
            dedupClusterKeepers.set(cl.id, meta.path);
            (cl.members || []).forEach((m) => {
              if (m.file.path === meta.path) dedupClusterMoves.delete(m.file.path);
              else if (!dedupExcludedClusters.has(cl.id)) dedupClusterMoves.add(m.file.path);
            });
            renderDedupResults();
          });
          actions.appendChild(keepBtn);
        }
        const copyBtn = document.createElement('button');
        copyBtn.type = 'button';
        copyBtn.className = 'btn btn--sm btn--muted btn-copy-inline';
        copyBtn.title = `Copia nome (${meta.filename})`;
        copyBtn.innerHTML = '<svg class="i"><use href="#copy"></use></svg>';
        copyBtn.addEventListener('click', () => copyTextToClipboard(meta.filename));
        const revBtn = document.createElement('button');
        revBtn.type = 'button';
        revBtn.className = 'btn btn--sm btn--muted btn-copy-inline';
        revBtn.title = 'Mostra in Esplora File';
        revBtn.innerHTML = '<svg class="i"><use href="#folder"></use></svg>';
        revBtn.addEventListener('click', () => invoke('reveal_in_explorer', { path: meta.path }));
        actions.appendChild(copyBtn);
        actions.appendChild(revBtn);

        if (!isKeeper) {
          const moveOneBtn = document.createElement('button');
          moveOneBtn.type = 'button';
          moveOneBtn.className = 'btn btn--sm btn--active';
          moveOneBtn.textContent = 'Sposta';
          moveOneBtn.disabled = isExcluded;
          moveOneBtn.addEventListener('click', () => moveDuplicatePaths([meta.path]));
          actions.appendChild(moveOneBtn);
        }

        tile.appendChild(actions);
        grid.appendChild(tile);
      });

      card.appendChild(grid);
      host.appendChild(card);
    });

    pairs.forEach((pair) => {
      const card = document.createElement('div');
      card.className = 'dedup-pair-card';
      const choice = dedupPairChoices.get(pair.id) || 'keep_both';

      const buildSide = (sideLabel, meta, isKeepSide, isMoveSide) => {
        const side = document.createElement('div');
        side.className = 'dedup-side' + (isKeepSide ? ' is-preferred' : '') + (isMoveSide ? ' is-marked-move' : '');

        const tBtn = document.createElement('button');
        tBtn.type = 'button';
        tBtn.className = 'dedup-thumb-btn';
        attachDedupThumb(tBtn, meta.path, meta.filename, observer);
        side.appendChild(tBtn);

        const sMeta = document.createElement('div');
        sMeta.className = 'dedup-side-meta';
        const resStr = meta.width && meta.height ? `${meta.width}×${meta.height}` : 'res. n/d';
        const catStr = meta.category ? ` · ${meta.category}` : '';
        sMeta.innerHTML = `
          <div class="row-wrap">
            <span class="badge ${isKeepSide ? 'badge--ok' : 'badge--muted'}">${sideLabel}${isKeepSide ? ' ★' : ''}</span>
            <span class="review-filename"></span>
          </div>
          <div class="small-tag mono">${resStr} · ${formatBytes(meta.size_bytes)}${catStr}</div>
          <div class="row-wrap"></div>
        `;
        sMeta.querySelector('.review-filename').textContent = meta.filename;
        const btnWrap = sMeta.querySelectorAll('.row-wrap')[1];
        const copyBtn = document.createElement('button');
        copyBtn.type = 'button';
        copyBtn.className = 'btn btn--sm btn--muted btn-copy-inline';
        copyBtn.title = `Copia nome (${meta.filename})`;
        copyBtn.innerHTML = '<svg class="i"><use href="#copy"></use></svg>';
        copyBtn.addEventListener('click', () => copyTextToClipboard(meta.filename));
        const revBtn = document.createElement('button');
        revBtn.type = 'button';
        revBtn.className = 'btn btn--sm btn--muted btn-copy-inline';
        revBtn.title = 'Mostra in Esplora File';
        revBtn.innerHTML = '<svg class="i"><use href="#folder"></use></svg>';
        revBtn.addEventListener('click', () => invoke('reveal_in_explorer', { path: meta.path }));
        btnWrap.appendChild(copyBtn);
        btnWrap.appendChild(revBtn);

        side.appendChild(sMeta);
        return side;
      };

      const sideA = buildSide('FOTO A', pair.file_a, choice === 'keep_a', choice === 'keep_b');
      const sideB = buildSide('FOTO B', pair.file_b, choice === 'keep_b', choice === 'keep_a');

      const center = document.createElement('div');
      center.className = 'dedup-center-meta';

      const kindLabelMap = {
        visual_duplicate: ['VISIVO ≤4 BIT', 'badge--ok'],
        ai_duplicate: ['AI: DUPLICATO', 'badge--ok'],
        ai_burst_keep_best: ['AI: RAFFICA', 'badge--warn'],
        ai_different: ['AI: DIVERSE', 'badge--muted'],
        ambiguous_pending: ['AMBIGUO', 'badge--warn'],
        ai_error_fallback: ['ERRORE AI (SICURO)', 'badge--crit'],
      };
      const [badgeText, badgeCls] = kindLabelMap[pair.kind] || [pair.kind.toUpperCase(), 'badge--muted'];

      const badges = document.createElement('div');
      badges.className = 'row-wrap';
      badges.style.justifyContent = 'center';
      badges.innerHTML = `
        <span class="badge ${badgeCls}">${badgeText}</span>
        <span class="badge badge--muted">${pair.hamming_distance}/64 bit</span>
        ${pair.from_cache ? '<span class="badge badge--muted">CACHE</span>' : ''}
      `;
      center.appendChild(badges);

      const reason = document.createElement('div');
      reason.className = 'dedup-reason';
      reason.textContent = pair.reason;
      center.appendChild(reason);

      const sel = document.createElement('select');
      sel.className = 'field-select mono';
      sel.style.width = '100%';
      sel.innerHTML = `
        <option value="keep_both">Mantieni entrambi</option>
        <option value="keep_a">Tieni A → sposta B</option>
        <option value="keep_b">Tieni B → sposta A</option>
      `;
      sel.value = choice;
      sel.addEventListener('change', (e) => {
        dedupPairChoices.set(pair.id, e.target.value);
        renderDedupResults();
      });
      center.appendChild(sel);

      if (choice !== 'keep_both') {
        const applyOneBtn = document.createElement('button');
        applyOneBtn.type = 'button';
        applyOneBtn.className = 'btn btn--sm btn--active';
        applyOneBtn.textContent = choice === 'keep_a' ? 'Sposta B' : 'Sposta A';
        applyOneBtn.addEventListener('click', () => {
          const target = choice === 'keep_a' ? pair.file_b.path : pair.file_a.path;
          moveDuplicatePaths([target]);
        });
        center.appendChild(applyOneBtn);
      }

      card.appendChild(sideA);
      card.appendChild(center);
      card.appendChild(sideB);
      host.appendChild(card);
    });

    updateDedupSelectionSummary();
    if (hadResults) {
      requestAnimationFrame(() => window.scrollTo(0, prevScrollY));
    }
  }

  async function openLightbox(filePath, title) {
    if (!invoke) return;
    $('lightbox-title').textContent = title || 'Anteprima';
    $('lightbox-img-wrap').innerHTML = '<div class="hint" style="padding: 28px;">Caricamento anteprima...</div>';
    $('lightbox-modal').hidden = false;
    document.body.classList.add('no-scroll');
    try {
      const dataUrl = await invoke('get_image_thumbnail', { path: filePath, maxSize: 960 });
      if ($('lightbox-modal').hidden) return;
      $('lightbox-img-wrap').innerHTML = '';
      const img = document.createElement('img');
      img.src = dataUrl;
      img.alt = title || '';
      $('lightbox-img-wrap').appendChild(img);
    } catch (err) {
      $('lightbox-img-wrap').innerHTML = `<div class="hint hint--error" style="padding: 24px;">Impossibile aprire anteprima: ${err}</div>`;
    }
  }

  function closeLightbox() {
    $('lightbox-modal').hidden = true;
    $('lightbox-img-wrap').innerHTML = '';
    if (!fbState.open) {
      document.body.classList.remove('no-scroll');
    }
  }

  async function applyReviewDecisions(decisions) {
    if (!invoke || !config) return;
    if (!decisions || decisions.length === 0) {
      toast('Seleziona almeno una nuova categoria diversa dal fallback.', 'warn');
      return;
    }
    readFormIntoConfig();
    try {
      const res = await invoke('apply_review', { config, decisions });
      if (res.errors && res.errors.length > 0) {
        toast(`Applicate ${res.applied}, errori: ${res.errors.length} (${res.errors[0]})`, 'crit');
      } else if (res.applied > 0) {
        const verb = config.action === 'move' ? 'spostati' : 'copiati';
        toast(`${res.applied} file ${verb} con successo.`);
      } else {
        toast('Nessuna modifica applicata.', 'warn');
      }
      await refreshReview();
      refreshScan();
    } catch (err) {
      toast(`Errore applicazione revisione: ${err}`, 'crit');
    }
  }

  function renderReviewList() {
    if (reviewObserver) {
      reviewObserver.disconnect();
      reviewObserver = null;
    }
    reviewGen += 1;
    const gen = reviewGen;

    const host = $('review-list');
    const fallback = config?.fallback_folder || 'da_rivedere';
    const destDir = (config?.dest_dir || '').replace(/[\\/]+$/, '');
    $('review-folder-path').textContent = destDir ? `${destDir}\\${fallback}` : fallback;
    if ($('review-count-badge')) $('review-count-badge').textContent = String(reviewItems.length);
    if ($('dashboard-review-panel')) $('dashboard-review-panel').hidden = !dashboardReviewVisible;
    renderActionSelector();

    if (reviewItems.length === 0) {
      $('btn-review-apply-all').disabled = true;
      host.innerHTML = `
        <div class="empty-state">
          <svg class="i" style="width: 28px; height: 28px; color: var(--turquoise);"><use href="#circle-check"></use></svg>
          <div class="hint" style="margin: 0;">Nessun file da rivedere in "${fallback}".</div>
        </div>
      `;
      return;
    }

    $('btn-review-apply-all').disabled = false;
    host.innerHTML = '';

    const activeCatNames = (config?.categories || []).map((c) => c.name);
    const observer = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (!entry.isIntersecting) return;
          observer.unobserve(entry.target);
          const filePath = entry.target.dataset.revPath;
          const fileName = entry.target.dataset.revName;
          if (!filePath || gen !== reviewGen) return;

          if (thumbCache.has(filePath)) {
            renderThumbImage(entry.target, thumbCache.get(filePath), fileName);
            return;
          }
          invoke('get_image_thumbnail', { path: filePath, maxSize: 180 })
            .then((dataUrl) => {
              if (thumbCache.size >= 200) {
                const oldestKey = thumbCache.keys().next().value;
                if (oldestKey !== undefined) thumbCache.delete(oldestKey);
              }
              thumbCache.set(filePath, dataUrl);
              if (gen === reviewGen) {
                renderThumbImage(entry.target, dataUrl, fileName);
              }
            })
            .catch(() => {
              if (gen === reviewGen) {
                const lbl = entry.target.querySelector('.fb-thumb-status');
                if (lbl) lbl.textContent = 'NO PREVIEW';
              }
            });
        });
      },
      { root: host, rootMargin: '200px' }
    );
    reviewObserver = observer;

    reviewItems.forEach((item) => {
      const card = document.createElement('div');
      card.className = 'review-card';

      const thumbBtn = document.createElement('button');
      thumbBtn.type = 'button';
      thumbBtn.className = 'review-thumb-btn';
      thumbBtn.title = item.is_previewable ? 'Clicca per ingrandire' : item.file_path;
      if (item.is_previewable) {
        if (thumbCache.has(item.file_path)) {
          renderThumbImage(thumbBtn, thumbCache.get(item.file_path), item.filename);
        } else {
          thumbBtn.innerHTML = `
            <div class="fb-thumb-placeholder">
              <svg class="i"><use href="#image"></use></svg>
              <span class="fb-thumb-status">CARICO...</span>
            </div>
          `;
          thumbBtn.dataset.revPath = item.file_path;
          thumbBtn.dataset.revName = item.filename;
          observer.observe(thumbBtn);
        }
        thumbBtn.addEventListener('click', () => openLightbox(item.file_path, item.filename));
      } else {
        thumbBtn.innerHTML = `
          <div class="fb-thumb-placeholder">
            <svg class="i"><use href="#file-text"></use></svg>
            <span>${(item.ext || 'FILE').toUpperCase()}</span>
          </div>
        `;
      }

      const info = document.createElement('div');
      info.className = 'review-info';

      const nameRow = document.createElement('div');
      nameRow.className = 'review-filename-row';

      const nameEl = document.createElement('span');
      nameEl.className = 'review-filename';
      nameEl.textContent = item.filename;

      const copyBtn = document.createElement('button');
      copyBtn.type = 'button';
      copyBtn.className = 'btn btn--sm btn--muted btn-copy-inline';
      copyBtn.title = `Copia nome file (${item.filename})`;
      copyBtn.innerHTML = '<svg class="i"><use href="#copy"></use></svg>';
      copyBtn.addEventListener('click', () => copyTextToClipboard(item.filename));

      const sizeTag = document.createElement('span');
      sizeTag.className = 'small-tag mono';
      sizeTag.textContent = formatBytes(item.size_bytes);

      const openBtn = document.createElement('button');
      openBtn.type = 'button';
      openBtn.className = 'btn btn--sm btn--muted btn-copy-inline';
      openBtn.title = 'Mostra in Esplora File';
      openBtn.innerHTML = '<svg class="i"><use href="#folder"></use></svg>';
      openBtn.addEventListener('click', () => invoke('reveal_in_explorer', { path: item.file_path }));

      nameRow.appendChild(nameEl);
      nameRow.appendChild(copyBtn);
      nameRow.appendChild(openBtn);
      nameRow.appendChild(sizeTag);
      info.appendChild(nameRow);

      const suggRow = document.createElement('div');
      suggRow.className = 'review-suggestions';
      if (item.top_scores && item.top_scores.length > 0) {
        item.top_scores.forEach((sc, idx) => {
          const b = document.createElement('span');
          b.className = 'badge ' + (idx === 0 ? 'badge--warn' : 'badge--muted');
          b.textContent = `${sc.category}: ${Math.round(sc.probability * 100)}%`;
          suggRow.appendChild(b);
        });
      } else {
        const hint = document.createElement('span');
        hint.className = 'small-tag';
        hint.textContent = 'Nessuna stima AI salvata per questo file.';
        suggRow.appendChild(hint);
      }
      info.appendChild(suggRow);

      const controls = document.createElement('div');
      controls.className = 'review-controls';

      const select = document.createElement('select');
      select.className = 'field-select review-select mono';
      select.setAttribute('aria-label', `Categoria per ${item.filename}`);

      const keepOpt = document.createElement('option');
      keepOpt.value = fallback;
      keepOpt.textContent = `Mantieni in ${fallback}`;
      select.appendChild(keepOpt);

      activeCatNames.forEach((catName) => {
        const opt = document.createElement('option');
        opt.value = catName;
        opt.textContent = catName;
        select.appendChild(opt);
      });

      let chosen = reviewSelections.get(item.file_path);
      if (!chosen) {
        if (item.suggested_category && activeCatNames.includes(item.suggested_category)) {
          chosen = item.suggested_category;
        } else {
          chosen = fallback;
        }
        reviewSelections.set(item.file_path, chosen);
      }
      select.value = chosen;
      select.addEventListener('change', (e) => {
        reviewSelections.set(item.file_path, e.target.value);
      });

      const confirmBtn = document.createElement('button');
      confirmBtn.type = 'button';
      confirmBtn.className = 'btn btn--sm btn--active';
      confirmBtn.innerHTML = '<svg class="i"><use href="#check"></use></svg> Conferma';
      confirmBtn.addEventListener('click', () => {
        const targetCat = select.value;
        if (!targetCat || targetCat === fallback) {
          toast('Scegli una categoria diversa dal fallback per confermare.', 'warn');
          return;
        }
        applyReviewDecisions([{ file_path: item.file_path, target_category: targetCat }]);
      });

      controls.appendChild(select);
      controls.appendChild(confirmBtn);

      card.appendChild(thumbBtn);
      card.appendChild(info);
      card.appendChild(controls);
      host.appendChild(card);
    });
  }

  async function refreshReview() {
    if (!invoke || !config) return;
    readFormIntoConfig();
    try {
      const items = await invoke('get_review_items', { config });
      reviewItems = Array.isArray(items) ? items : [];
      const nextMap = new Map();
      reviewItems.forEach((item) => {
        if (reviewSelections.has(item.file_path)) {
          nextMap.set(item.file_path, reviewSelections.get(item.file_path));
        }
      });
      reviewSelections = nextMap;
      renderReviewList();
    } catch (err) {
      toast(`Errore caricamento revisione: ${err}`, 'crit');
    }
  }

  function formatBytes(bytes) {
    if (!Number.isFinite(bytes) || bytes < 1024) return `${bytes || 0} B`;
    const units = ['KB', 'MB', 'GB'];
    let val = bytes / 1024;
    let idx = 0;
    while (val >= 1024 && idx < units.length - 1) {
      val /= 1024;
      idx++;
    }
    return `${val >= 10 ? val.toFixed(0) : val.toFixed(1)} ${units[idx]}`;
  }

  function renderThumbImage(thumbBox, dataUrl, altText) {
    thumbBox.innerHTML = '';
    const img = document.createElement('img');
    img.src = dataUrl;
    img.alt = altText;
    thumbBox.appendChild(img);
  }

  function pumpThumbnailQueue() {
    if (!invoke || !fbState.open) return;
    while (fbState.activeLoads < 3 && fbState.queue.length > 0) {
      const task = fbState.queue.shift();
      if (!task || task.gen !== fbState.generation) continue;

      if (thumbCache.has(task.filePath)) {
        renderThumbImage(task.thumbBox, thumbCache.get(task.filePath), task.name);
        continue;
      }

      fbState.activeLoads++;
      invoke('get_image_thumbnail', { path: task.filePath, maxSize: 180 })
        .then((dataUrl) => {
          if (thumbCache.size >= 200) {
            const oldestKey = thumbCache.keys().next().value;
            if (oldestKey !== undefined) thumbCache.delete(oldestKey);
          }
          thumbCache.set(task.filePath, dataUrl);
          if (fbState.open && task.gen === fbState.generation) {
            renderThumbImage(task.thumbBox, dataUrl, task.name);
          }
        })
        .catch(() => {
          if (fbState.open && task.gen === fbState.generation) {
            const label = task.thumbBox.querySelector('.fb-thumb-status');
            if (label) label.textContent = 'NO PREVIEW';
          }
        })
        .finally(() => {
          fbState.activeLoads = Math.max(0, fbState.activeLoads - 1);
          pumpThumbnailQueue();
        });
    }
  }

  function enqueueThumbnail(filePath, name, thumbBox, gen) {
    if (thumbCache.has(filePath)) {
      renderThumbImage(thumbBox, thumbCache.get(filePath), name);
      return;
    }
    fbState.queue.push({ filePath, name, thumbBox, gen });
    pumpThumbnailQueue();
  }

  function renderBrowserRoots() {
    const sidebar = $('fb-sidebar');
    sidebar.innerHTML = '';
    const currLower = (fbState.currentPath || '').toLowerCase();

    fbRoots.forEach((root) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'fb-root-btn' + (currLower === root.path.toLowerCase() ? ' is-active' : '');
      btn.innerHTML = `<svg class="i"><use href="#${root.icon || 'folder'}"></use></svg><span></span>`;
      btn.querySelector('span').textContent = root.label;
      btn.title = root.path;
      btn.addEventListener('click', () => navigateFolderBrowser(root.path));
      sidebar.appendChild(btn);
    });
  }

  function renderBreadcrumbs(currentPath) {
    const host = $('fb-breadcrumbs');
    host.innerHTML = '';
    if (!currentPath) return;

    const parts = [];
    const winDrive = /^([a-zA-Z]:\\)(.*)$/.exec(currentPath);
    if (winDrive) {
      let acc = winDrive[1];
      parts.push({ label: winDrive[1], path: acc });
      winDrive[2]
        .split(/[\\/]/)
        .filter(Boolean)
        .forEach((seg) => {
          acc = acc.endsWith('\\') ? `${acc}${seg}` : `${acc}\\${seg}`;
          parts.push({ label: seg, path: acc });
        });
    } else {
      let acc = '';
      parts.push({ label: '/', path: '/' });
      currentPath
        .split('/')
        .filter(Boolean)
        .forEach((seg) => {
          acc += `/${seg}`;
          parts.push({ label: seg, path: acc });
        });
    }

    parts.forEach((part, idx) => {
      if (idx > 0) {
        const sep = document.createElement('span');
        sep.className = 'fb-crumb-sep';
        sep.textContent = '›';
        host.appendChild(sep);
      }
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'fb-crumb-btn' + (idx === parts.length - 1 ? ' is-current' : '');
      btn.textContent = part.label;
      btn.addEventListener('click', () => navigateFolderBrowser(part.path));
      host.appendChild(btn);
    });
  }

  async function navigateFolderBrowser(targetPath) {
    if (!invoke) return;
    fbState.generation++;
    const gen = fbState.generation;
    fbState.queue = [];
    if (fbState.observer) {
      fbState.observer.disconnect();
      fbState.observer = null;
    }

    try {
      const res = await invoke('browse_directory', {
        path: targetPath || '',
        validExtensions: config?.valid_extensions || [],
      });
      if (!fbState.open || gen !== fbState.generation) return;

      fbState.currentPath = res.current_path;
      fbState.parentPath = res.parent_path || null;

      $('fb-path-input').value = res.current_path;
      $('fb-btn-up').disabled = !fbState.parentPath;
      $('fb-new-folder-bar').hidden = true;
      renderBreadcrumbs(res.current_path);
      renderBrowserRoots();

      const foldersSection = $('fb-folders-section');
      const foldersGrid = $('fb-folders-grid');
      foldersGrid.innerHTML = '';
      if (res.folders.length > 0) {
        foldersSection.hidden = false;
        $('fb-folders-label').textContent = `Cartelle (${res.folders.length})`;
        res.folders.forEach((folder) => {
          const btn = document.createElement('button');
          btn.type = 'button';
          btn.className = 'fb-folder-card';
          btn.title = folder.path;
          btn.innerHTML = `<svg class="i"><use href="#folder"></use></svg><span class="fb-folder-name"></span>`;
          btn.querySelector('.fb-folder-name').textContent = folder.name;
          btn.addEventListener('click', () => navigateFolderBrowser(folder.path));
          foldersGrid.appendChild(btn);
        });
      } else {
        foldersSection.hidden = true;
      }

      const filesSection = $('fb-files-section');
      const filesGrid = $('fb-files-grid');
      filesGrid.innerHTML = '';

      const observer = new IntersectionObserver(
        (entries) => {
          entries.forEach((entry) => {
            if (!entry.isIntersecting) return;
            observer.unobserve(entry.target);
            const { filePath, fileName } = entry.target.dataset;
            if (filePath) {
              enqueueThumbnail(filePath, fileName, entry.target, gen);
            }
          });
        },
        { root: $('fb-content'), rootMargin: '200px' }
      );
      fbState.observer = observer;

      let validCount = 0;
      if (res.files.length > 0) {
        filesSection.hidden = false;
        $('fb-files-label').textContent = `File nella cartella (${res.files.length})`;
        res.files.forEach((file) => {
          if (file.is_valid_image) validCount++;

          const card = document.createElement('div');
          card.className = 'fb-file-card' + (file.is_valid_image ? ' is-valid' : '');
          card.title = file.path;

          const thumbBox = document.createElement('div');
          thumbBox.className = 'fb-thumb-box';
          const iconName = file.is_previewable ? 'image' : 'file-text';
          const statusLabel = file.is_previewable ? 'CARICAMENTO...' : (file.ext || 'FILE').toUpperCase();
          thumbBox.innerHTML = `
            <div class="fb-thumb-placeholder">
              <svg class="i"><use href="#${iconName}"></use></svg>
              <span class="fb-thumb-status"></span>
            </div>
          `;
          thumbBox.querySelector('.fb-thumb-status').textContent = statusLabel;

          if (file.is_previewable) {
            if (thumbCache.has(file.path)) {
              renderThumbImage(thumbBox, thumbCache.get(file.path), file.name);
            } else {
              thumbBox.dataset.filePath = file.path;
              thumbBox.dataset.fileName = file.name;
              observer.observe(thumbBox);
            }
          }

          const info = document.createElement('div');
          info.className = 'fb-file-info';

          const nameEl = document.createElement('div');
          nameEl.className = 'fb-file-name';
          nameEl.textContent = file.name;

          const metaEl = document.createElement('div');
          metaEl.className = 'fb-file-meta';
          const sizeSpan = document.createElement('span');
          sizeSpan.textContent = formatBytes(file.size_bytes);
          const badge = document.createElement('span');
          badge.className = 'badge ' + (file.is_valid_image ? 'badge--ok' : 'badge--muted');
          badge.textContent = file.is_valid_image ? 'VALIDA' : (file.ext ? file.ext.replace('.', '').toUpperCase() : 'ESCLUSO');

          metaEl.appendChild(sizeSpan);
          metaEl.appendChild(badge);
          info.appendChild(nameEl);
          info.appendChild(metaEl);

          card.appendChild(thumbBox);
          card.appendChild(info);
          filesGrid.appendChild(card);
        });
      } else {
        filesSection.hidden = true;
      }

      $('fb-empty').hidden = res.folders.length > 0 || res.files.length > 0;
      const otherCount = res.files.length - validCount;
      $('fb-summary').textContent =
        `${res.folders.length} cartelle · ${validCount} immagini valide · ${otherCount} altri file`;
      $('fb-content').scrollTop = 0;
    } catch (err) {
      toast(`Errore apertura cartella: ${err}`, 'crit');
    }
  }

  async function openFolderBrowser(target, initialPath) {
    if (!invoke) return;
    fbState.open = true;
    fbState.target = target;
    $('fb-modal-title').textContent =
      target === 'source'
        ? 'Seleziona cartella sorgente'
        : target === 'dest'
        ? 'Seleziona cartella destinazione'
        : 'Seleziona cartella per controllo duplicati';
    $('folder-modal').hidden = false;
    document.body.classList.add('no-scroll');

    if (fbRoots.length === 0) {
      try {
        fbRoots = await invoke('get_browser_roots');
      } catch (err) {
        fbRoots = [];
      }
    }
    await navigateFolderBrowser(initialPath);
  }

  function closeFolderBrowser() {
    fbState.open = false;
    fbState.generation++;
    fbState.queue = [];
    if (fbState.observer) {
      fbState.observer.disconnect();
      fbState.observer = null;
    }
    $('fb-new-folder-bar').hidden = true;
    $('folder-modal').hidden = true;
    document.body.classList.remove('no-scroll');
  }

  async function init() {
    await loadSprite();
    wireEvents();

    if (!invoke) {
      toast('Modalità anteprima browser (Tauri non rilevato).', 'warn');
      return;
    }

    if (listen) {
      try {
        await listen('sort-event', (event) => {
          handleSortEvent(event.payload);
        });
        await listen('dedup-event', (event) => {
          handleDedupEvent(event.payload);
        });
      } catch (err) {
        toast(`Errore listener eventi: ${err}`, 'crit');
      }
    }

    try {
      config = await invoke('get_config');
      populateUI();
      await refreshProfilesUI();
      await refreshHistory();
      await refreshReview();
      await refreshScan();
      await refreshDedupScan();
    } catch (err) {
      toast(`Errore caricamento config: ${err}`, 'crit');
    }
  }

  document.addEventListener('DOMContentLoaded', init);
})();
