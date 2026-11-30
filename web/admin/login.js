// Login / first-time password setup for the admin page (src/adminauth.rs).
(async () => {
  const $ = (id) => document.getElementById(id);
  const post = (path, body) => fetch(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })
    .then(async (r) => ({ ok: r.ok, j: await r.json().catch(() => ({})) }));
  let st;
  try { st = await (await fetch('/api/auth')).json(); } catch (e) { $('err').textContent = 'Server nicht erreichbar.'; return; }
  const next = () => location.replace('/' + (location.hash || ''));
  if (st.logged_in) { next(); return; }
  const setup = !st.set;
  if (setup) {
    $('title').textContent = 'Passwort festlegen';
    $('hint').textContent = `Erster Zugriff: Lege das Admin-Passwort fest (mindestens ${st.min_length} Zeichen). Den Einrichtungscode hat der Server beim Start ausgegeben.`;
    $('code-row').hidden = false;
    $('pw2-row').hidden = false;
    $('pw').autocomplete = 'new-password';
    $('go').textContent = 'Passwort speichern';
    $('code').focus();
  } else {
    $('pw').autocomplete = 'current-password';
    $('pw').focus();
  }
  $('form').addEventListener('submit', async (ev) => {
    ev.preventDefault();
    $('err').textContent = '';
    if (setup && $('pw').value !== $('pw2').value) { $('err').textContent = 'Die Passwörter stimmen nicht überein.'; return; }
    $('go').disabled = true;
    const r = setup ? await post('/api/setup', { password: $('pw').value, code: $('code').value }) : await post('/api/login', { password: $('pw').value });
    $('go').disabled = false;
    if (r.ok) next(); else $('err').textContent = r.j.error || 'Fehler.';
  });
})();
