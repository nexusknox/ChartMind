// Keeps a market page current without reloading it. Every few seconds it
// asks the server for the latest price and forming candle; when a new
// candle has closed it fetches the redrawn chart. Polling pauses while the
// tab is hidden. Without JavaScript the page simply shows the data as it
// was when loaded.
(function () {
  "use strict";
  var POLL_MS = 5000;
  var container = document.getElementById("market-chart");
  if (!container) {
    return;
  }
  var latestUrl = container.getAttribute("data-latest-url");
  var chartUrl = container.getAttribute("data-chart-url");
  var lastClosed = Number(container.getAttribute("data-last-closed")) || 0;
  var busy = false;

  function setText(id, value) {
    var el = document.getElementById(id);
    if (el && typeof value === "string") {
      el.textContent = value;
    }
  }

  function refreshChart() {
    return fetch(chartUrl, { credentials: "same-origin" })
      .then(function (response) {
        if (!response.ok) {
          throw new Error("chart " + response.status);
        }
        return response.text();
      })
      .then(function (html) {
        // The fragment is rendered by our own server with escaped values.
        var holder = document.createElement("div");
        holder.innerHTML = html;
        var fresh = holder.firstElementChild;
        if (!fresh) {
          return;
        }
        lastClosed = Number(fresh.getAttribute("data-last-closed")) || lastClosed;
        container.innerHTML = fresh.innerHTML;
      });
  }

  function poll() {
    if (busy || document.hidden) {
      return;
    }
    busy = true;
    fetch(latestUrl, { credentials: "same-origin", headers: { Accept: "application/json" } })
      .then(function (response) {
        return response.json();
      })
      .then(function (data) {
        if (data.error) {
          setText("stream-status", data.error);
          return null;
        }
        if (data.price) {
          var price = document.getElementById("live-price");
          if (price && price.firstChild) {
            price.firstChild.nodeValue = data.price + " ";
          }
        }
        setText("stream-status", data.stream);
        if (data.forming) {
          setText("forming-open", data.forming.open);
          setText("forming-high", data.forming.high);
          setText("forming-low", data.forming.low);
          setText("forming-close", data.forming.close);
          setText("forming-closes", data.forming.closes_at);
        }
        if (data.last_closed_open_time > lastClosed) {
          return refreshChart();
        }
        return null;
      })
      .catch(function () {
        setText("stream-status", "Could not refresh market data; retrying.");
      })
      .then(function () {
        busy = false;
      });
  }

  setInterval(poll, POLL_MS);
})();
