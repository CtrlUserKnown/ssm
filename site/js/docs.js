(function () {
  var scrollEl = document.getElementById('docs-scroll');
  var sections = document.querySelectorAll('.docs-content section[id]');
  var links = document.querySelectorAll('.docs-sidebar a');

  if (!scrollEl || !sections.length || !links.length) return;

  function onScroll() {
    var containerTop = scrollEl.getBoundingClientRect().top;
    var scrollPos = scrollEl.scrollTop + 20;
    var current = '';

    sections.forEach(function (section) {
      var offset = section.getBoundingClientRect().top - containerTop + scrollEl.scrollTop;
      if (offset <= scrollPos) {
        current = section.getAttribute('id');
      }
    });

    links.forEach(function (link) {
      link.classList.remove('active');
      if (link.getAttribute('href') === '#' + current) {
        link.classList.add('active');
      }
    });
  }

  scrollEl.addEventListener('scroll', onScroll, { passive: true });
  onScroll();
})();
