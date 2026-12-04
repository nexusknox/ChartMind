// Small progressive enhancements. The site works without JavaScript.
document.addEventListener("DOMContentLoaded", function () {
  // Mark the navigation link for the current page.
  var links = document.querySelectorAll(".nav a[href]");
  for (var i = 0; i < links.length; i++) {
    if (links[i].getAttribute("href") === window.location.pathname) {
      links[i].setAttribute("aria-current", "page");
    }
  }
});
