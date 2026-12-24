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
for (const group of document.querySelectorAll('[data-switcher]')) {
  const controls = group.querySelector('[role="group"]');
  const buttons = controls.querySelectorAll('button');
  function select(selected) {
    for (const button of buttons) {
      const active = button === selected;
      button.setAttribute('aria-pressed', active ? 'true' : 'false');
      document.getElementById(button.getAttribute('aria-controls')).hidden = !active;
    }
  }
  for (const button of buttons) {
    button.addEventListener('click', () => select(button));
  }
  select(controls.querySelector('[aria-pressed="true"]'));
  controls.hidden = false;
}

const toast = document.querySelector('.toast');
let dismiss;
for (const button of document.querySelectorAll('.command button')) {
  button.hidden = false;
  const command = button.parentElement.querySelector('code');
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(command.textContent);
      toast.textContent = 'Command copied';
      button.querySelector('use').setAttribute('href', '#tick');
      setTimeout(() => button.querySelector('use').setAttribute('href', '#duplicate'), 1800);
    } catch {
      // Local file previews and browsers with clipboard access disabled need manual copy.
      window.getSelection().selectAllChildren(command);
      toast.textContent = 'Command selected. Use your device’s Copy action.';
    }
    clearTimeout(dismiss);
    dismiss = setTimeout(() => { toast.textContent = ''; }, 2600);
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

function pointDifference(metric, tool) {
  const difference = benchmarkValue(metric, 'fcg impact') - benchmarkValue(metric, tool);
  return (difference > 0 ? '+' : '') + difference.toFixed(1) + ' points';
}

function updateComparison() {
  const metric = comparison.querySelector('[aria-pressed="true"]').getAttribute('aria-controls');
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
    factor.textContent = pointDifference('precision', tool);
    measure.textContent = 'precision';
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
comparison.querySelector('.tabs').addEventListener('click', updateComparison);
updateComparison();
compare.hidden = false;
compare.previousElementSibling.removeAttribute('hidden');
comparison.querySelector('.matchup').hidden = false;
