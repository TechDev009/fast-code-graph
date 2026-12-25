const menu = document.querySelector('#menu');
const navigation = document.querySelector('#navigation');
const compact = window.matchMedia('(max-width: 780px)');

function setMenu(open) {
  menu.setAttribute('aria-expanded', open ? 'true' : 'false');
  navigation.hidden = compact.matches && !open;
}

setMenu(false);
menu.hidden = false;
menu.addEventListener('click', () => setMenu(navigation.hidden));
compact.addEventListener('change', () => setMenu(false));
document.addEventListener('click', event => {
  if (compact.matches && !menu.contains(event.target)) setMenu(false);
});
document.addEventListener('focusin', event => {
  if (compact.matches && !navigation.contains(event.target) && !menu.contains(event.target)) {
    setMenu(false);
  }
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && menu.getAttribute('aria-expanded') === 'true') {
    setMenu(false);
    menu.focus();
  }
});

// The page starts with every example visible for readers without JavaScript.
// Progressively enhance each switcher to WAI-ARIA tabs with arrow-key navigation
// and searchable `hidden="until-found"` panels when supported.
for (const group of document.querySelectorAll('[data-switcher]')) {
  const controls = group.querySelector('[role="group"]');
  const buttons = Array.from(controls.querySelectorAll('button'));
  const panels = buttons.map(button => document.getElementById(button.getAttribute('aria-controls')));
  const isVertical = controls.classList.contains('tool-list');

  controls.setAttribute('role', 'tablist');
  if (isVertical) controls.setAttribute('aria-orientation', 'vertical');

  buttons.forEach((button, index) => {
    const panel = panels[index];
    const tabId = button.id || `${panel.id}-tab`;
    button.id = tabId;
    button.type = 'button';
    button.setAttribute('role', 'tab');
    button.removeAttribute('aria-pressed');
    button.removeAttribute('aria-controls');
    panel.setAttribute('role', 'tabpanel');
    panel.setAttribute('aria-labelledby', tabId);
  });

  function select(selected, focusTab = false) {
    buttons.forEach((button, index) => {
      const active = button === selected;
      const panel = panels[index];
      button.setAttribute('aria-selected', active ? 'true' : 'false');
      button.tabIndex = active ? 0 : -1;
      if (active) {
        panel.hidden = false;
        panel.tabIndex = panel.querySelector('a, button, input, select, [tabindex]') ? -1 : 0;
      } else {
        panel.hidden = 'until-found';
        panel.removeAttribute('tabindex');
      }
    });
    if (focusTab) selected.focus();
    group.dispatchEvent(new CustomEvent('switcher:change', { detail: { selected } }));
  }

  buttons.forEach((button, index) => {
    button.addEventListener('click', () => select(button));
    button.addEventListener('keydown', event => {
      const prevKey = isVertical ? 'ArrowUp' : 'ArrowLeft';
      const nextKey = isVertical ? 'ArrowDown' : 'ArrowRight';
      let targetIndex = -1;
      if (event.key === nextKey) targetIndex = (index + 1) % buttons.length;
      else if (event.key === prevKey) targetIndex = (index - 1 + buttons.length) % buttons.length;
      else if (event.key === 'Home') targetIndex = 0;
      else if (event.key === 'End') targetIndex = buttons.length - 1;
      if (targetIndex >= 0) {
        event.preventDefault();
        select(buttons[targetIndex], true);
      }
    });
    panels[index].addEventListener('beforematch', () => select(button));
  });

  const initial = group.querySelector('[aria-pressed="true"], [aria-selected="true"]') || buttons[0];
  select(initial);
  controls.hidden = false;
}

const toast = document.querySelector('.toast');
const iconTimers = new WeakMap();
let dismiss;
let lastToastMessage = '';

function announceToast(text) {
  let message = text;
  if (message === lastToastMessage) message += '\u00A0';
  lastToastMessage = message;
  toast.textContent = message;
  clearTimeout(dismiss);
  dismiss = setTimeout(() => { toast.textContent = ''; }, 2600);
}

function legacyCopy(text) {
  const previousFocus = document.activeElement;
  const field = Object.assign(document.createElement('textarea'), { value: text });
  field.setAttribute('readonly', '');
  field.style.cssText = 'position:fixed;inset-block-start:0;opacity:0';
  document.body.append(field);
  field.select();
  try {
    return document.execCommand('copy');
  } finally {
    field.remove();
    previousFocus?.focus({ preventScroll: true });
  }
}

for (const button of document.querySelectorAll('.command button')) {
  button.hidden = false;
  const command = button.parentElement.querySelector('code');
  button.addEventListener('click', async () => {
    const text = command.textContent.trim();
    let ok = false;
    try {
      await navigator.clipboard.writeText(text);
      ok = true;
    } catch {
      ok = legacyCopy(text);
    }
    if (ok) {
      announceToast('Command copied');
      button.querySelector('use').setAttribute('href', '#tick');
      clearTimeout(iconTimers.get(button));
      iconTimers.set(button, setTimeout(() => {
        button.querySelector('use').setAttribute('href', '#duplicate');
      }, 1800));
    } else {
      window.getSelection().selectAllChildren(command);
      announceToast('Command selected. Use your device’s Copy action.');
    }
  });
}

const comparison = document.querySelector('.comparison');
const compare = document.getElementById('compare');

function benchmarkRow(metric, tool) {
  return Array.from(document.querySelectorAll('#' + metric + ' .bar')).find(row =>
    row.querySelector('.who').textContent === tool
  );
}

function benchmarkValue(metric, tool) {
  return parseFloat(benchmarkRow(metric, tool).querySelector('.val').textContent);
}

function benchmarkNote(metric, tool) {
  return benchmarkRow(metric, tool).querySelector('.val small')?.textContent?.trim() || '';
}

function pointDifference(metric, tool) {
  const difference = benchmarkValue(metric, 'fcg impact') - benchmarkValue(metric, tool);
  return (difference > 0 ? '+' : '') + difference.toFixed(1) + ' points';
}

function updateComparison() {
  const activeTab = comparison.querySelector('[aria-selected="true"]');
  const metric = activeTab ? activeTab.id.replace(/-tab$/, '') : 'time';
  const indexing = metric === 'time' || metric === 'memory';
  const tool = !indexing && compare.value === 'CodeGraph' ? 'CodeGraph callers' : compare.value;
  document.getElementById('subject').textContent = indexing ? 'FCG' : 'fcg impact';
  document.getElementById('opponent').textContent = tool;
  comparison.querySelector('.selected')?.classList.remove('selected');
  benchmarkRow(metric, tool).classList.add('selected');

  const factor = document.getElementById('factor');
  const measure = document.getElementById('measure');
  const savings = document.getElementById('savings');
  const cost = document.getElementById('cost');
  if (indexing) {
    const speed = benchmarkValue('time', tool) / benchmarkValue('time', 'FCG');
    const memory = benchmarkValue('memory', 'FCG') / benchmarkValue('memory', tool);
    factor.textContent = speed.toFixed(2) + '×';
    measure.textContent = 'the indexing speed';
    savings.textContent = Math.round(100 * (1 - memory)) + '%';
    cost.textContent = 'less peak memory';
  } else if (metric === 'precision' || metric === 'recall') {
    const note = benchmarkNote('precision', tool);
    factor.textContent = pointDifference('precision', tool);
    measure.textContent = note ? `precision (${note})` : 'precision';
    savings.textContent = pointDifference('recall', tool);
    cost.textContent = 'recall';
  } else {
    const tokens = benchmarkValue('tokens', 'fcg impact') - benchmarkValue('tokens', tool);
    factor.textContent = Math.abs(tokens).toFixed(0);
    measure.textContent = (tokens < 0 ? 'fewer' : 'more') + (Math.abs(tokens) === 1 ? ' token' : ' tokens');
    savings.textContent = pointDifference('source', tool);
    cost.textContent = 'source retrieval';
  }
}

compare.addEventListener('change', updateComparison);
comparison.addEventListener('switcher:change', updateComparison);
updateComparison();
compare.hidden = false;
compare.previousElementSibling.removeAttribute('hidden');
comparison.querySelector('.matchup').hidden = false;
