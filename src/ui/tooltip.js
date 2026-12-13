let tipEl = null;
let showTimer = null;
let activeTarget = null;

function ensureTipEl() {
  if (tipEl || typeof document === 'undefined') return tipEl;
  const el = document.createElement('div');
  el.className = 'ws-tooltip';
  el.setAttribute('role', 'tooltip');
  el.style.cssText = [
    'position:fixed',
    'z-index:2000',
    'pointer-events:none',
    'padding:4px 8px',
    'border-radius:6px',
    'font-size:12px',
    'font-weight:500',
    'line-height:1.3',
    'max-width:260px',
    'background:var(--ws-ink, #18181b)',
    'color:var(--ws-surface, #ffffff)',
    'box-shadow:0 4px 14px rgba(0,0,0,0.18)',
    'opacity:0',
    'transition:opacity 100ms ease',
    'white-space:pre-wrap',
  ].join(';');
  document.body.appendChild(el);
  tipEl = el;
  return el;
}

function parseBinding(binding) {
  const v = binding.value;
  const side = binding.modifiers.bottom ? 'bottom'
    : binding.modifiers.left ? 'left'
    : binding.modifiers.right ? 'right'
    : 'top';
  if (typeof v === 'string') return { text: v, delay: 200, disabled: !v, side };
  if (v && typeof v === 'object') {
    const text = String(v.value ?? '');
    return { text, delay: v.showDelay ?? 200, disabled: !!v.disabled || !text, side };
  }
  return { text: '', delay: 200, disabled: true, side };
}

function hideTip() {
  if (showTimer) { clearTimeout(showTimer); showTimer = null; }
  activeTarget = null;
  if (tipEl) tipEl.style.opacity = '0';
}

function showTip(el, cfg) {
  if (cfg.disabled || !cfg.text) return;
  const tip = ensureTipEl();
  if (!tip) return;
  tip.textContent = cfg.text;
  tip.style.left = '-9999px';
  tip.style.top = '-9999px';
  tip.style.opacity = '1';
  const rect = el.getBoundingClientRect();
  const tw = tip.offsetWidth;
  const th = tip.offsetHeight;
  const gap = 6;
  let top = rect.top - th - gap;
  let left = rect.left + (rect.width - tw) / 2;
  if (cfg.side === 'bottom' || top < 6) top = rect.bottom + gap;
  else if (cfg.side === 'left') { top = rect.top + (rect.height - th) / 2; left = rect.left - tw - gap; }
  else if (cfg.side === 'right') { top = rect.top + (rect.height - th) / 2; left = rect.right + gap; }
  left = Math.max(6, Math.min(left, window.innerWidth - tw - 6));
  top = Math.max(6, Math.min(top, window.innerHeight - th - 6));
  tip.style.left = `${Math.round(left)}px`;
  tip.style.top = `${Math.round(top)}px`;
}

export const TooltipDirective = {
  mounted(el, binding) {
    el.__wsTip = parseBinding(binding);
    el.__wsTipEnter = () => {
      if (showTimer) clearTimeout(showTimer);
      activeTarget = el;
      const cfg = el.__wsTip;
      if (cfg.disabled || !cfg.text) return;
      if (cfg.delay <= 0) showTip(el, cfg);
      else showTimer = setTimeout(() => { if (activeTarget === el) showTip(el, cfg); }, cfg.delay);
    };
    el.__wsTipLeave = () => { if (activeTarget === el) hideTip(); };
    el.addEventListener('mouseenter', el.__wsTipEnter);
    el.addEventListener('mouseleave', el.__wsTipLeave);
    el.addEventListener('focus', el.__wsTipEnter);
    el.addEventListener('blur', el.__wsTipLeave);
  },
  updated(el, binding) {
    el.__wsTip = parseBinding(binding);
    if (activeTarget === el && tipEl && tipEl.style.opacity === '1') {
      if (el.__wsTip.disabled) hideTip();
      else showTip(el, el.__wsTip);
    }
  },
  beforeUnmount(el) {
    if (activeTarget === el) hideTip();
    el.removeEventListener('mouseenter', el.__wsTipEnter);
    el.removeEventListener('mouseleave', el.__wsTipLeave);
    el.removeEventListener('focus', el.__wsTipEnter);
    el.removeEventListener('blur', el.__wsTipLeave);
  },
};
