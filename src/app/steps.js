// Shared by the window (ui.html) and the floating bar (bar.html): a step line in plain words.
const esc = (s) => String(s ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
// A step line from the agent ("search \"cats\"", "click 250 82 \"Search\"", "press ctrl+t") as verb + argument.
const step = (line) => {
  const m = String(line).trim().match(/^(\w+)\s*(.*)$/) || [null, 'click', line];
  const verb = m[1].toLowerCase();
  let arg = m[2].replace(/\s+RISKY$/i, '');
  const q = arg.match(/"([^"]*)"/), f = verb === 'fill' && arg.match(/^\S+ "(.*?)" = "(.*)"$/);
  if (f) arg = `${f[1]}: ${f[2]}`; else if (q) arg = q[1];
  const label = { search: 'Search', open: 'Open', press: 'Press', type: 'Type', scroll: 'Scroll', click: 'Click', tap: 'Press', fill: 'Fill in', double: 'Double-click', rightclick: 'Right-click', drag: 'Drag', wait: 'Wait', look: 'Look', point: 'Show', done: 'Done' }[verb] || verb;
  return { verb, label, arg };
};
// The step that needs a yes, in words: "Press the button “Delete account”".
const plain = (line) => {
  const t = String(line).replace(/\s+RISKY$/i, ''), st = step(t), role = (t.match(/^tap (\w+)/) || [])[1];
  if (st.verb === 'tap') return `Press the ${role} “${st.arg}”`;
  if (['click', 'double', 'rightclick'].includes(st.verb)) return `${st.label} “${st.arg}”`;
  if (['type', 'fill', 'open', 'press', 'search'].includes(st.verb)) return `${st.label} ${st.verb === 'press' ? st.arg : `“${st.arg}”`}`;
  return t;
};
