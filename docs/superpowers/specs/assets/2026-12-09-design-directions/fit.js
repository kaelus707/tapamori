// Scale each fixed-size view to the width of its frame.
(function () {
  function fit() {
    document.querySelectorAll('.frame > [data-view]').forEach(function (v) {
      var s = v.parentElement.clientWidth / v.offsetWidth;
      v.style.transform = 'scale(' + s + ')';
      v.parentElement.style.height = (v.offsetHeight * s) + 'px';
    });
  }
  fit(); addEventListener('resize', fit); if (document.fonts) document.fonts.ready.then(fit);
})();
// Grayscale check: every view at once.
(function () {
  var b = document.getElementById('gray');
  if (!b) return;
  b.addEventListener('click', function () {
    var on = b.getAttribute('aria-pressed') !== 'true';
    b.setAttribute('aria-pressed', String(on));
    document.body.classList.toggle('is-gray', on);
  });
})();
