// Applies a stored manual colour scheme before first paint (avoids a flash).
try {
  var t = localStorage.getItem('btvocab-theme');
  if (t === 'light' || t === 'dark') document.documentElement.dataset.theme = t;
} catch (e) { /* storage unavailable */ }
