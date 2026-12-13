<script lang="ts">
  import { api } from '../lib/api';
  import { src, dst, config, isDark, planMeta, pathSep } from '../lib/store';
  import { convertSep as toNativeSep, normalizeSep as withTrailingSep, isRootPath, parentPath } from '../lib/paths';
  import { trapFocus } from '../lib/focusTrap';
  import type { BrowseEntry, SyncStatus, Theme } from '../lib/types';

  type Side = 'src' | 'dst';

  const {
    status = 'idle',
    previewing = false,
    running = false,
    driveMode = 'auto',
    onpreview,
    onrun,
    onpause,
    oncancel,
    onlevels,
    onshowAbout,
    onshowLicenses,
    onshowLog,
  }: {
    status?: SyncStatus;
    previewing?: boolean;
    running?: boolean;
    driveMode?: 'auto' | 'ssd' | 'hdd';
    onpreview: () => void;
    onrun: () => void;
    /** Resolves to the pause state the server now holds, or null on failure. */
    onpause: () => Promise<boolean | null>;
    oncancel: () => void;
    /** The Levels choice changed: re-collapse the tree to that depth. */
    onlevels: (levels: number) => void;
    onshowAbout: () => void;
    onshowLicenses: () => void;
    onshowLog: () => void;
  } = $props();

  let menuOpen = $state(false);
  // Close shuts the server down and cancels whatever is running. While a plan
  // is live the first click only arms it, so a stray click cannot throw away
  // a run; an idle app closes at once.
  let closeArmed = $state(false);
  let closeArmTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => () => clearTimeout(closeArmTimer));
  // A pause was requested and the executor has not reached its next
  // checkpoint yet. POST /pause toggles, so a second click in that window
  // would silently resume: the button stays disabled until the state settles.
  let pausing = $state(false);
  let pauseInFlight = $state(false);
  let browsingSide: Side | null = $state(null);
  let browseEntries: BrowseEntry[] = $state([]);
  let browsePath = $state('');

  // Path validity: null = unchecked (empty), true = valid dir, false = missing/file
  let srcExists: boolean | null = $state(null);
  let dstExists: boolean | null = $state(null);

  // Autocomplete state per side
  let srcCompletions: string[] = $state([]);
  let dstCompletions: string[] = $state([]);
  let srcDropdown = $state(false);
  let dstDropdown = $state(false);
  let srcHighlight = $state(-1);
  let dstHighlight = $state(-1);

  let statTimers: Record<string, ReturnType<typeof setTimeout>> = {};
  let completeTimers: Record<string, ReturnType<typeof setTimeout>> = {};
  // Whether each input has focus: a completion answering after blur must not
  // reopen the dropdown.
  let inputFocused: Record<Side, boolean> = { src: false, dst: false };

  // One in-flight stat per side: a path on a stalled network share or a
  // sleeping drive can take seconds to answer, and the 500ms poller below
  // must not stack requests behind it.
  let statInFlight: Record<string, boolean> = {};

  function pathOf(side: Side): string {
    return side === 'src' ? $src : $dst;
  }

  async function runStatCheck(path: string, side: Side) {
    if (statInFlight[side]) return;
    statInFlight[side] = true;
    let ok = false;
    try {
      const s = await api.stat(path);
      ok = s.exists && s.is_dir;
    } catch {
      ok = false;
    } finally {
      statInFlight[side] = false;
    }
    // Drop the result if the user edited the path while the stat was running.
    if (path !== pathOf(side)) return;
    if (side === 'src') srcExists = ok;
    else dstExists = ok;
  }

  function scheduleStatCheck(path: string, side: Side) {
    clearTimeout(statTimers[side]);
    if (!path.trim()) {
      if (side === 'src') srcExists = null;
      else dstExists = null;
      return;
    }
    statTimers[side] = setTimeout(() => runStatCheck(path, side), 350);
  }

  // Availability changes without any input event, in both directions: the
  // user mounts the container, plugs the drive back in or the share
  // reconnects, and equally unmounts, unplugs or loses it again. Re-stat both
  // sides so the GUI tracks that on its own instead of waiting for an edit.
  $effect(() => {
    const timer = setInterval(() => {
      if (srcExists !== null && $src.trim()) runStatCheck($src, 'src');
      if (dstExists !== null && $dst.trim()) runStatCheck($dst, 'dst');
    }, 500);
    return () => clearInterval(timer);
  });

  function setDropdown(side: Side, completions: string[]) {
    if (side === 'src') {
      srcCompletions = completions;
      srcHighlight = -1;
      srcDropdown = completions.length > 0;
    } else {
      dstCompletions = completions;
      dstHighlight = -1;
      dstDropdown = completions.length > 0;
    }
  }

  function closeDropdown(side: Side) {
    if (side === 'src') { srcDropdown = false; srcHighlight = -1; }
    else { dstDropdown = false; dstHighlight = -1; }
  }

  function scheduleComplete(path: string, side: Side) {
    clearTimeout(completeTimers[side]);
    completeTimers[side] = setTimeout(async () => {
      let completions: string[] = [];
      try {
        completions = (await api.complete(path)).completions;
      } catch { /* treated as no completions */ }
      // Stale answer: the input moved on (a newer request owns it), or the
      // user left the field while this one was in flight.
      if (path !== pathOf(side) || !inputFocused[side]) return;
      setDropdown(side, completions);
    }, 120);
  }

  function convertSep(p: string): string {
    return toNativeSep(p, $pathSep);
  }

  function normalizeSep(p: string): string {
    return withTrailingSep(p, $pathSep);
  }

  function onPathInput(side: Side) {
    const raw = pathOf(side);
    const converted = convertSep(raw);
    if (converted !== raw) {
      if (side === 'src') src.set(converted);
      else dst.set(converted);
    }
    scheduleComplete(converted, side);
  }

  function onPathKeydown(e: KeyboardEvent, side: Side) {
    const completions = side === 'src' ? srcCompletions : dstCompletions;
    const open = (side === 'src' ? srcDropdown : dstDropdown) && completions.length > 0;
    // A closed dropdown owns no keys: Enter, Tab and the arrows keep their
    // normal meaning instead of acting on a hidden highlighted entry.
    if (!open) return;
    const highlight = side === 'src' ? srcHighlight : dstHighlight;
    const setHL = (h: number) => { if (side === 'src') srcHighlight = h; else dstHighlight = h; };

    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setHL(Math.min(highlight + 1, completions.length - 1));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setHL(Math.max(highlight - 1, 0));
    } else if ((e.key === 'Enter' || e.key === 'Tab') && highlight >= 0) {
      // Tab without a highlight falls through to the browser's own tab
      // order, which is the only keyboard route to the action row.
      e.preventDefault();
      pickCompletion(completions[highlight], side);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      closeDropdown(side);
    }
  }

  function pickCompletion(path: string, side: Side) {
    path = normalizeSep(path);
    clearTimeout(completeTimers[side]);
    if (side === 'src') {
      src.set(path);
      srcCompletions = [];
    } else {
      dst.set(path);
      dstCompletions = [];
    }
    closeDropdown(side);
    // Re-run stat immediately for the chosen path
    scheduleStatCheck(path, side);
  }

  function onPathFocus(side: Side) {
    inputFocused[side] = true;
  }

  function onPathBlur(side: Side) {
    inputFocused[side] = false;
    clearTimeout(completeTimers[side]);
    // Append trailing separator now that the user has finished typing.
    const raw = pathOf(side);
    const normalized = normalizeSep(raw);
    if (normalized !== raw) {
      if (side === 'src') src.set(normalized);
      else dst.set(normalized);
    }
    // Delay dropdown close so a mousedown on a completion item fires first.
    setTimeout(() => closeDropdown(side), 150);
  }

  $effect(() => { scheduleStatCheck($src, 'src'); });
  $effect(() => { scheduleStatCheck($dst, 'dst'); });

  const isBusy = $derived(status === 'running' || status === 'previewing' || previewing || running);
  const isPreviewing = $derived(status === 'previewing' || previewing);
  const isRunning = $derived(status === 'running' || running);
  const isPaused = $derived(status === 'paused');
  // While a plan is live the endpoints are fixed: the executor works from
  // the plan's own roots and POST /run rejects a mismatching pair, so an
  // edit here could not take effect anyway. Paused counts as locked: a
  // paused run is resumable and still owns the plan. A cancelled one is not:
  // the server drops its plan, and the next Run needs a fresh preview.
  const pathsLocked = $derived(isBusy || isPaused);
  // Clear the "Pausing" transient label once the backend actually pauses (or stops).
  $effect(() => { if (isPaused || !isBusy) pausing = false; });
  const canPreview = $derived(!isBusy && !isPaused
    && srcExists === true          // SRC must exist and be a directory
    && dstExists === true);        // DST must exist and be a directory
  const canRun = $derived((status === 'idle' || status === 'done' || status === 'cancelled')
    && !running
    && !!$src.trim() && !!$dst.trim()
    && $planMeta.totalOps > 0);
  // Only an executing run can pause: a preview ignores the pause flag.
  const canPause = $derived(status === 'running' || isPaused);
  const canCancel = $derived(isBusy || isPaused);

  async function togglePause() {
    if (pauseInFlight || pausing) return;
    pauseInFlight = true;
    const paused = await onpause();
    pauseInFlight = false;
    // Label from the server's answer: "Pausing..." until the status catches
    // up, or nothing when it resumed (or the request failed).
    pausing = paused === true && status !== 'paused';
  }

  function normalizeBrowseResult(result: { path: string; entries: BrowseEntry[] }) {
    browsePath = normalizeSep(result.path);
    browseEntries = result.entries.map(e => ({ ...e, path: normalizeSep(e.path) }));
  }

  async function openBrowse(side: Side) {
    browsingSide = side;
    const startPath = pathOf(side) || '';
    try {
      normalizeBrowseResult(await api.browse(startPath));
    } catch (err) {
      alert(`Browse failed: ${err}`);
      browsingSide = null;
    }
  }

  async function navigateBrowse(path: string) {
    try {
      normalizeBrowseResult(await api.browse(path));
    } catch (err) {
      alert(`Navigation failed: ${err}`);
    }
  }

  function selectBrowseDir(path: string) {
    path = normalizeSep(path);
    if (browsingSide === 'src') src.set(path);
    else dst.set(path);
    browsingSide = null;
  }

  function closeBrowse() { browsingSide = null; }

  async function toggleDark() {
    const newDark = !$isDark;
    isDark.set(newDark);
    const theme: Theme = newDark ? 'dark' : 'light';
    config.update(c => ({ ...c, theme }));
    // Persist just the theme: the server merges it and owns the rest (the
    // last-used paths in particular, which a whole-config PUT used to reset).
    try {
      config.set(await api.putConfig({ theme }));
    } catch (err) {
      console.error('Could not save theme:', err);
    }
  }

  async function toggleFollow() {
    const follow_active = !$config.follow_active;
    config.update(c => ({ ...c, follow_active }));
    try {
      config.set(await api.putConfig({ follow_active }));
    } catch (err) {
      console.error('Could not save the follow setting:', err);
    }
  }

  // Levels: how many folder levels the tree shows, 0 for all. Never locked:
  // it only shapes the view, so it works mid-run too. A depth outside the
  // list (hand-edited into the config) is offered as well, so the dropdown
  // can show it.
  const LEVEL_CHOICES = [0, 1, 2, 3, 4, 5, 6, 7, 8];
  const levelChoices = $derived(LEVEL_CHOICES.includes($config.tree_levels)
    ? LEVEL_CHOICES
    : [...LEVEL_CHOICES, $config.tree_levels]);

  async function setLevels(tree_levels: number) {
    config.update(c => ({ ...c, tree_levels }));
    onlevels(tree_levels);
    try {
      config.set(await api.putConfig({ tree_levels }));
    } catch (err) {
      console.error('Could not save the levels setting:', err);
    }
  }

  function closeMenu() { menuOpen = false; }

  async function requestClose() {
    clearTimeout(closeArmTimer);
    if (pathsLocked && !closeArmed) {
      closeArmed = true;
      closeArmTimer = setTimeout(() => { closeArmed = false; }, 3000);
      return;
    }
    closeArmed = false;
    await api.shutdown().catch(() => {});
  }

  const driveTitle: Record<'auto' | 'ssd' | 'hdd', string> = {
    auto: 'Drive type is detected when a preview or run starts',
    ssd: 'Solid-state drives: parallel I/O',
    hdd: 'Spinning drive involved: serial I/O',
  };
</script>

<div class="topbar">
  <!-- Line 1: title + toolbar -->
  <div class="row row-1">
    <span class="app-title">
      <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="22" height="22" style="vertical-align:middle;border-radius:5px;margin-right:6px;">
        <rect width="100" height="100" rx="18" fill="#1E40AF"/>
        <path d="M8 24 L60 24 L60 16 L88 31 L60 46 L60 38 L8 38 Z" fill="white"/>
        <path d="M8 62 L60 62 L60 54 L88 69 L60 84 L60 76 L8 76 Z" fill="white"/>
      </svg>dirsync</span>
    <div class="tools">
      <button type="button" class="icon-btn" title="Log" aria-label="Log" onclick={onshowLog}>
        <svg class="icon" viewBox="0 0 16 16" aria-hidden="true">
          <path d="M4 1.5h5.5l3 3v10H4z M9.5 1.5v3h3 M6.5 8h4 M6.5 10.5h4 M6.5 13h2.5" />
        </svg>
      </button>
      <button
        type="button"
        class="icon-btn"
        title={$isDark ? 'Light mode' : 'Dark mode'}
        aria-label={$isDark ? 'Light mode' : 'Dark mode'}
        onclick={toggleDark}
      >
        <!-- Shows the mode a click switches to. -->
        {#if $isDark}
          <svg class="icon" viewBox="0 0 16 16" aria-hidden="true">
            <circle cx="8" cy="8" r="3" />
            <path d="M8 1.5V3 M8 13v1.5 M1.5 8H3 M13 8h1.5 M3.4 3.4l1.06 1.06 M11.54 11.54l1.06 1.06 M3.4 12.6l1.06-1.06 M11.54 4.46l1.06-1.06" />
          </svg>
        {:else}
          <svg class="icon" viewBox="0 0 16 16" aria-hidden="true">
            <path d="M13 9.5A5.5 5.5 0 1 1 6.5 3a5 5 0 0 0 6.5 6.5z" />
          </svg>
        {/if}
      </button>
      <button
        type="button"
        class="icon-btn close"
        class:armed={closeArmed}
        title={closeArmed ? 'Click again to close' : 'Close dirsync'}
        aria-label={closeArmed ? 'Click again to close' : 'Close dirsync'}
        onclick={requestClose}
      >
        <svg class="icon" viewBox="0 0 16 16" aria-hidden="true">
          <path d="M8 1.5v6 M4.5 3.8a5.5 5.5 0 1 0 7 0" />
        </svg>
        {#if closeArmed}<span class="armed-label">Click again to close</span>{/if}
      </button>
      <div class="menu-wrap">
        <button
          type="button"
          class="icon-btn"
          title="More"
          aria-label="More"
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          onclick={() => menuOpen = !menuOpen}
        >
          <svg class="icon" viewBox="0 0 16 16" aria-hidden="true">
            <circle class="dot" cx="4" cy="8" r="1.25" />
            <circle class="dot" cx="8" cy="8" r="1.25" />
            <circle class="dot" cx="12" cy="8" r="1.25" />
          </svg>
        </button>
        {#if menuOpen}
          <div class="backdrop" role="presentation" onclick={closeMenu}></div>
          <div class="dropdown">
            <button type="button" onclick={() => { menuOpen = false; onshowLicenses(); }}>Licenses</button>
            <button type="button" onclick={() => { menuOpen = false; onshowAbout(); }}>About</button>
          </div>
        {/if}
      </div>
    </div>
  </div>

  <!-- Line 2: SRC / DST paths -->
  <div class="row row-2">
    <div class="path-group">
      <span class="path-label">SRC</span>
      <div class="path-input-wrap">
        <input
          class="path-input"
          class:path-missing={srcExists === false}
          disabled={pathsLocked}
          bind:value={$src}
          placeholder="/source/directory"
          autocomplete="off"
          oninput={() => onPathInput('src')}
          onkeydown={(e) => onPathKeydown(e, 'src')}
          onfocus={() => onPathFocus('src')}
          onblur={() => onPathBlur('src')}
        />
        {#if srcDropdown}
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <div class="ac-dropdown" onmousedown={(e) => e.preventDefault()}>
            {#each srcCompletions as c, i}
              <button
                type="button"
                class="ac-item"
                class:ac-highlight={i === srcHighlight}
                title={c}
                onmouseenter={() => srcHighlight = i}
                onclick={() => pickCompletion(c, 'src')}
              >{c}</button>
            {/each}
          </div>
        {/if}
      </div>
      <button type="button" class="browse-btn" disabled={pathsLocked} title="Choose the source directory" onclick={() => openBrowse('src')}>Browse…</button>
    </div>
    <div class="path-group">
      <span class="path-label">DST</span>
      <div class="path-input-wrap">
        <input
          class="path-input"
          class:path-missing={dstExists === false}
          disabled={pathsLocked}
          bind:value={$dst}
          placeholder="/destination/directory"
          autocomplete="off"
          oninput={() => onPathInput('dst')}
          onkeydown={(e) => onPathKeydown(e, 'dst')}
          onfocus={() => onPathFocus('dst')}
          onblur={() => onPathBlur('dst')}
        />
        {#if dstDropdown}
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <div class="ac-dropdown" onmousedown={(e) => e.preventDefault()}>
            {#each dstCompletions as c, i}
              <button
                type="button"
                class="ac-item"
                class:ac-highlight={i === dstHighlight}
                title={c}
                onmouseenter={() => dstHighlight = i}
                onclick={() => pickCompletion(c, 'dst')}
              >{c}</button>
            {/each}
          </div>
        {/if}
      </div>
      <button type="button" class="browse-btn" disabled={pathsLocked} title="Choose the destination directory" onclick={() => openBrowse('dst')}>Browse…</button>
    </div>
  </div>

  <!-- Line 3: actions -->
  <div class="row row-3">
    <button
      type="button"
      class="action-btn primary"
      disabled={!canPreview}
      title="Scan SRC and DST and list what a run would change: nothing is written"
      onclick={onpreview}
    >
      {isPreviewing ? 'Scanning…' : 'Preview'}
    </button>
    <button
      type="button"
      class="action-btn success"
      disabled={!canRun}
      title="Apply the previewed changes so DST mirrors SRC"
      onclick={onrun}
    >
      {isRunning && status !== 'running' ? 'Running…' : 'Run'}
    </button>
    <button
      type="button"
      class="action-btn warn"
      disabled={!canPause || pauseInFlight || pausing}
      title={isPaused ? 'Continue the paused run' : 'Hold the run before its next file operation'}
      onclick={togglePause}
    >
      {isPaused ? 'Resume' : pausing ? 'Pausing…' : 'Pause'}
    </button>
    <button
      type="button"
      class="action-btn danger"
      disabled={!canCancel}
      title="Stop the scan or run: operations already done are not undone"
      onclick={oncancel}
    >
      Cancel
    </button>
    {#if status !== 'idle' || previewing || running}
      {@const displayStatus = (status === 'idle' && previewing) ? 'previewing' : (status === 'idle' && running) ? 'running' : status}
      <span class="status-badge status-{displayStatus}">{displayStatus}</span>
    {/if}
    <button
      type="button"
      class="follow-toggle"
      aria-pressed={$config.follow_active}
      title={$config.follow_active
        ? 'Following the directory being synced: click to stop'
        : 'Scroll to the directory being synced during a run'}
      onclick={toggleFollow}
    >Follow</button>
    <label class="levels" title="How many folder levels the tree shows: deeper folders start collapsed">
      <span class="levels-label">Levels</span>
      <select class="levels-select" onchange={(e) => setLevels(Number(e.currentTarget.value))}>
        {#each levelChoices as n (n)}
          <option value={n} selected={n === $config.tree_levels}>{n === 0 ? 'All' : n}</option>
        {/each}
      </select>
    </label>
    <span class="drive" title={driveTitle[driveMode]}>
      <span class="drive-badge drive-badge-{driveMode}">{driveMode.toUpperCase()}</span>
    </span>
  </div>
</div>

<!-- Browse dialog -->
{#if browsingSide}
  <div class="overlay" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) closeBrowse(); }}>
    <div
      class="browse-dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="browse-title"
      tabindex="-1"
      use:trapFocus={{ onclose: closeBrowse }}
    >
      <div class="browse-header">
        <span class="browse-title" id="browse-title">Select {browsingSide.toUpperCase()} directory</span>
        <button type="button" class="close-btn" aria-label="Close" title="Close" onclick={closeBrowse}>✕</button>
      </div>
      <div class="browse-path-bar">
        <input
          class="browse-path-input"
          aria-label="Directory path"
          data-autofocus
          bind:value={browsePath}
          onchange={() => navigateBrowse(browsePath)}
        />
      </div>
      <div class="browse-list">
        <!-- No ".." at a root: there is nothing above it to list. -->
        {#if browsePath && !isRootPath(browsePath)}
          <button type="button" class="browse-entry dir" title="Parent directory" onclick={() => navigateBrowse(parentPath(browsePath))}>
            <span class="entry-icon">📁</span>..
          </button>
        {/if}
        {#each browseEntries as entry}
          <button
            type="button"
            class="browse-entry"
            class:dir={entry.is_dir}
            onclick={() => entry.is_dir ? navigateBrowse(entry.path) : null}
          >
            <span class="entry-icon">{entry.is_dir ? '📁' : '📄'}</span>
            {entry.name}
          </button>
        {/each}
      </div>
      <div class="browse-footer">
        <button type="button" class="action-btn primary" title={browsePath} onclick={() => selectBrowseDir(browsePath)}>
          Select "{browsePath.split(/[\\/]/).pop() || browsePath}"
        </button>
        <button type="button" class="action-btn" onclick={closeBrowse}>Cancel</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .topbar {
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
  }
  .row + .row { border-top: 1px solid var(--border-subtle); }

  /* Row 1 */
  .app-title {
    font-size: 15px;
    font-weight: 700;
    color: var(--text);
    flex: 1;
    letter-spacing: -0.3px;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .icon-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    min-width: 28px;
    height: 26px;
    padding: 0 5px;
    box-sizing: border-box;
    background: none;
    border: 1px solid var(--border);
    border-radius: 6px;
    cursor: pointer;
    color: var(--text);
  }
  .icon-btn:hover { background: var(--hover); }
  .icon {
    width: 16px;
    height: 16px;
    flex-shrink: 0;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.5;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .icon .dot { fill: currentColor; stroke: none; }
  .icon-btn.close:hover { color: var(--accent-red); border-color: var(--accent-red); }
  .icon-btn.close.armed,
  .icon-btn.close.armed:hover {
    background: var(--accent-red);
    border-color: var(--accent-red);
    color: #fff;
  }
  .armed-label { font-size: 12px; font-weight: 500; white-space: nowrap; }

  /* Row 3: follow toggle and drive mode, pushed to the right edge. The toggle
     takes the green of the directory markers it scrolls to while on. */
  .follow-toggle {
    margin-left: auto;
    display: inline-flex;
    align-items: center;
    height: 24px;
    padding: 0 9px;
    background: none;
    border: 1px solid var(--border);
    border-radius: 12px;
    cursor: pointer;
    font-size: 11px;
    font-weight: 600;
    color: var(--text-muted);
  }
  .follow-toggle:hover { background: var(--hover); }
  .follow-toggle[aria-pressed='true'] { color: var(--accent-green); border-color: var(--accent-green); }
  .levels {
    margin-left: 10px;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    color: var(--text-muted);
  }
  .levels-select {
    height: 24px;
    padding: 0 6px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 12px;
    font-size: 11px;
    font-weight: 600;
    font-family: inherit;
    color: var(--text);
    cursor: pointer;
  }
  .levels-select:hover { background: var(--hover); }
  .drive {
    margin-left: 10px;
    display: flex;
    align-items: center;
  }
  .drive-badge {
    font-size: 10px;
    font-weight: 700;
    padding: 2px 7px;
    border-radius: 10px;
    letter-spacing: 0.5px;
  }
  .drive-badge-auto { background: var(--btn-bg); color: var(--text-muted); border: 1px solid var(--border); }
  .drive-badge-ssd  { background: #dbeafe; color: #1d4ed8; border: 1px solid #bfdbfe; }
  .drive-badge-hdd  { background: #fef9c3; color: #854d0e; border: 1px solid #fde68a; }

  .menu-wrap { position: relative; }
  .backdrop { position: fixed; inset: 0; z-index: 49; }
  .dropdown {
    position: absolute;
    right: 0;
    top: 100%;
    margin-top: 4px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: 0 4px 16px rgba(0,0,0,0.15);
    z-index: 50;
    display: flex;
    flex-direction: column;
    min-width: 160px;
    overflow: hidden;
  }
  .dropdown button {
    background: none;
    border: none;
    text-align: left;
    padding: 9px 16px;
    cursor: pointer;
    font-size: 13px;
    color: var(--text);
  }
  .dropdown button:hover { background: var(--hover); }

  /* Row 2 */
  .path-group {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .path-label {
    font-size: 11px;
    font-weight: 700;
    color: var(--text-muted);
    width: 28px;
  }
  .path-input-wrap {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    position: relative;
  }
  .path-input {
    width: 100%;
    box-sizing: border-box;
    background: var(--input-bg);
    border: 1px solid var(--border);
    border-radius: 5px;
    padding: 5px 8px;
    font-size: 12px;
    font-family: var(--font-mono);
    color: var(--text);
    outline: none;
  }
  .path-input:focus { border-color: var(--accent-blue); }
  /* Locked while a plan is live, matching the action buttons. */
  .path-input:disabled { opacity: 0.5; cursor: not-allowed; }
  .path-input.path-missing { color: var(--accent-red); border-color: var(--accent-red); }

  .ac-dropdown {
    position: absolute;
    top: calc(100% + 2px);
    left: 0;
    right: 0;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
    box-shadow: 0 4px 16px rgba(0,0,0,0.15);
    z-index: 200;
    max-height: 220px;
    overflow-y: auto;
  }
  .ac-item {
    display: block;
    width: 100%;
    text-align: left;
    background: none;
    border: none;
    padding: 5px 10px;
    font-size: 12px;
    font-family: var(--font-mono);
    color: var(--text);
    cursor: pointer;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .ac-item.ac-highlight { background: var(--accent-blue); color: #fff; }
  .browse-btn {
    background: none;
    border: 1px solid var(--border);
    border-radius: 5px;
    padding: 5px 10px;
    cursor: pointer;
    font-size: 12px;
    color: var(--text);
    white-space: nowrap;
  }
  .browse-btn:not(:disabled):hover { background: var(--hover); }
  .browse-btn:disabled { opacity: 0.35; cursor: not-allowed; }

  /* Row 3 */
  .action-btn {
    background: var(--btn-bg);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 5px 14px;
    cursor: pointer;
    font-size: 12px;
    font-weight: 500;
    color: var(--text);
    transition: opacity 0.1s;
  }
  .action-btn:disabled { opacity: 0.35; cursor: not-allowed; }
  .action-btn:not(:disabled):hover { opacity: 0.8; }
  .action-btn.primary { background: var(--accent-blue); color: #fff; border-color: var(--accent-blue); }
  .action-btn.success { background: var(--accent-green); color: #fff; border-color: var(--accent-green); }
  .action-btn.warn    { background: var(--accent-yellow); color: #333; border-color: var(--accent-yellow); }
  .action-btn.danger  { background: var(--accent-red); color: #fff; border-color: var(--accent-red); }

  .status-badge {
    font-size: 11px;
    font-weight: 600;
    padding: 2px 8px;
    border-radius: 10px;
    text-transform: uppercase;
    letter-spacing: 0.5px;
  }
  .status-running    { background: #d4f7e0; color: #15803d; }
  .status-previewing { background: #dbeafe; color: #1d4ed8; }
  .status-paused     { background: #fef9c3; color: #854d0e; }
  .status-done       { background: #d4f7e0; color: #15803d; }
  .status-cancelled  { background: #fee2e2; color: #b91c1c; }

  /* Browse overlay */
  .overlay {
    position: fixed;
    inset: 0;
    background: rgba(0,0,0,0.4);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 100;
  }
  .browse-dialog {
    outline: none;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 10px;
    width: min(560px, 90vw);
    max-height: 70vh;
    display: flex;
    flex-direction: column;
    box-shadow: 0 8px 32px rgba(0,0,0,0.2);
  }
  .browse-header {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 14px 16px;
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
  }
  .browse-title { font-size: 14px; font-weight: 600; color: var(--text); }
  .close-btn {
    background: none;
    border: none;
    cursor: pointer;
    font-size: 15px;
    color: var(--text-muted);
    padding: 3px 7px;
    border-radius: 4px;
  }
  .close-btn:hover { background: var(--hover); }
  .browse-path-bar {
    padding: 8px 12px;
    border-bottom: 1px solid var(--border-subtle);
    flex-shrink: 0;
  }
  .browse-path-input {
    width: 100%;
    background: var(--input-bg);
    border: 1px solid var(--border);
    border-radius: 5px;
    padding: 5px 8px;
    font-size: 12px;
    font-family: var(--font-mono);
    color: var(--text);
    box-sizing: border-box;
  }
  .browse-list {
    flex: 1;
    overflow-y: auto;
  }
  .browse-entry {
    width: 100%;
    text-align: left;
    background: none;
    border: none;
    font-size: inherit;
    font-family: inherit;
    color: inherit;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 7px 16px;
    font-size: 13px;
    color: var(--text);
    border-bottom: 1px solid var(--border-subtle);
    cursor: default;
  }
  .browse-entry.dir { cursor: pointer; }
  .browse-entry.dir:hover { background: var(--hover); }
  .entry-icon { font-size: 14px; }
  .browse-footer {
    display: flex;
    gap: 8px;
    padding: 10px 12px;
    border-top: 1px solid var(--border);
    flex-shrink: 0;
  }
</style>
