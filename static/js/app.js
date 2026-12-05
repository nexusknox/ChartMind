// Small progressive enhancements. The site works without JavaScript.
document.addEventListener("DOMContentLoaded", function () {
  // Mark the navigation link for the current page.
  var links = document.querySelectorAll(".nav a[href]");
  for (var i = 0; i < links.length; i++) {
    if (links[i].getAttribute("href") === window.location.pathname) {
      links[i].setAttribute("aria-current", "page");
    }
  }

  // Forms that take a while (chart upload and analysis): disable the
  // button after submitting so it is not sent twice, and say what is
  // happening.
  var busyForms = document.querySelectorAll("form[data-busy-text]");
  for (var j = 0; j < busyForms.length; j++) {
    busyForms[j].addEventListener("submit", function (event) {
      var form = event.currentTarget;
      var button = form.querySelector("button[type=submit]");
      if (button) {
        button.disabled = true;
      }
      var message = form.querySelector(".busy-message");
      if (message) {
        message.textContent = form.getAttribute("data-busy-text");
        message.hidden = false;
      }
    });
  }
});
