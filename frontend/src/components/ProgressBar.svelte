<script lang="ts">
  interface Props {
    value?: number;      // 0-100
    label?: string;
    visible?: boolean;
    color?: 'blue' | 'green';
    indeterminate?: boolean;
  }
  const { value = 0, label = '', visible = true, color = 'green', indeterminate = false }: Props = $props();

  const pct = $derived(indeterminate ? 100 : Math.min(100, Math.max(0, value)));
</script>

{#if visible}
  <div class="progress-wrap">
    <div class="progress-track">
      <div class={['progress-fill', color, { indeterminate }]} style="width: {pct}%"></div>
      <!-- The label twice: once in the track's text colour, and over it once
           in the fill's, clipped to the fill. The fill edge usually crosses
           the centred label, and no single colour reads on both sides. -->
      <span class="progress-label">{label}</span>
      <div class="on-fill" style="clip-path: inset(0 {100 - pct}% 0 0)" aria-hidden="true">
        <span class="progress-label">{label}</span>
      </div>
    </div>
  </div>
{/if}

<style>
  .progress-wrap {
    padding: 2px 0;
  }
  .progress-track {
    position: relative;
    height: 22px;
    background: var(--progress-track);
    border-radius: 4px;
    overflow: hidden;
  }
  .progress-fill {
    position: absolute;
    top: 0;
    left: 0;
    height: 100%;
    transition: width 0.15s ease;
    border-radius: 4px;
  }
  .progress-fill.green { background: var(--progress-green); }
  .progress-fill.blue  { background: var(--progress-blue); }
  .on-fill {
    position: absolute;
    inset: 0;
    /* Moves with the fill's own width transition. */
    transition: clip-path 0.15s ease;
  }
  .progress-label {
    position: absolute;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    font-size: 11px;
    font-weight: 600;
    color: var(--label-on-track);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 90%;
    pointer-events: none;
  }
  .on-fill .progress-label { color: var(--label-on-fill); }
</style>
