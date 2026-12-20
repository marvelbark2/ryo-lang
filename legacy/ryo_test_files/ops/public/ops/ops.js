function onLoad() {
  "use strict";

  const page = document.body ? (document.body.dataset.page || "") : "";

  // ── Shared helpers ──────────────────────────────────────────────────────────

  function byId(id) {
    return document.getElementById(id);
  }

  function setStatus(node, text, kind) {
    if (!node) return;
    node.textContent = text;
    node.classList.remove("error", "ok");
    if (kind) node.classList.add(kind);
  }

  // Ryo's `security { mode: "web_app" }` enforces a double-submit CSRF
  // pattern: the runtime auto-issues a `__csrf` cookie and requires the
  // `X-CSRF-Token` header on unsafe verbs to equal that cookie value.
  // We must therefore mirror the cookie into the header — NOT send the
  // app-issued login token.
  function readCookie(name) {
    const prefix = name + "=";
    const parts = (document.cookie || "").split(";");
    for (let i = 0; i < parts.length; i++) {
      const t = parts[i].trim();
      if (t.indexOf(prefix) === 0) return t.substring(prefix.length);
    }
    return "";
  }

  function csrfToken() {
    // Prefer the server-rendered `data-csrf` attribute on <body>; fall back
    // to reading the `__csrf` cookie directly (e.g. on the very first POST
    // before the page has been re-rendered).
    const fromBody = document.body && document.body.dataset && document.body.dataset.csrf;
    if (fromBody) return fromBody;
    return readCookie("__csrf");
  }

  async function requestJson(url, options) {
    const opts = options || {};
    const headers = Object.assign(
      { Accept: "application/json", "X-CSRF-Token": csrfToken() },
      opts.headers || {}
    );
    const response = await fetch(url, Object.assign({}, opts, { headers: headers, credentials: "include" }));
    let payload = null;
    try { payload = await response.json(); } catch (_e) { payload = null; }
    if (!response.ok) {
      const msg = payload && payload.error ? payload.error : response.status + " " + response.statusText;
      throw new Error(msg);
    }
    return payload;
  }

  function formData(form) {
    const out = {};
    new FormData(form).forEach(function (v, k) { out[k] = v; });
    return out;
  }

  // ── Active nav link ─────────────────────────────────────────────────────────

  function highlightNav() {
    const links = document.querySelectorAll(".nav-link[data-section]");
    links.forEach(function (link) {
      const section = link.dataset.section || "";
      if (section && page.startsWith(section)) {
        link.classList.add("active");
      }
    });
  }

  // ── Logout ──────────────────────────────────────────────────────────────────

  function bindLogout() {
    const btn = byId("logout-button");
    if (!btn) return;
    btn.addEventListener("click", async function () {
      try {
        await requestJson("/logout", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
      } catch (_e) { /* ignore */ }
      localStorage.removeItem("ops.user_role");
      window.location.href = "/login";
    });
  }

  // ── Route ───────────────────────────────────────────────────────────────────

  highlightNav();
  bindLogout();

  if (page === "login") { initLogin(); return; }
  if (page === "dashboard") { initDashboard(); }
  if (page === "release-new") { initReleaseNew(); }
  if (page === "release-detail") { initReleaseDetail(); }
  if (page === "deployment-new") { initDeploymentNew(); }
  if (page === "deployment-detail") { initDeploymentDetail(); }
  if (page === "incident-new") { initIncidentNew(); }
  if (page === "incident-detail") { initIncidentDetail(); }


  console.log(page)

  // ── Login ───────────────────────────────────────────────────────────────────

  function initLogin() {
    const form = byId("login-form");
    const status = byId("login-message");
    if (!form) return;

    form.addEventListener("submit", async function (event) {
      event.preventDefault();
      const email = String((form.elements.email || {}).value || "").trim();
      const password = String((form.elements.password || {}).value || "");
      const submitBtn = byId("login-submit");

      if (!email || !password) {
        setStatus(status, "Email and password are required.", "error");
        return;
      }

      if (submitBtn) submitBtn.disabled = true;
      setStatus(status, "Signing in...", "");

      try {
        const data = await requestJson("/login", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ email: email, password: password })
        });
        // Note: data.csrf_token from /login is unused — CSRF protection is
        // driven by the framework's `__csrf` cookie via double-submit.
        if (data && data.role) localStorage.setItem("ops.user_role", data.role);
        setStatus(status, "Login successful. Opening dashboard...", "ok");
        window.location.href = "/app/ui";
      } catch (err) {
        setStatus(status, err.message || "Login failed", "error");
      } finally {
        if (submitBtn) submitBtn.disabled = false;
      }
    });
  }

  // ── Dashboard ───────────────────────────────────────────────────────────────

  function initDashboard() {
    const refreshBtn = byId("refresh-dashboard");
    if (refreshBtn) {
      refreshBtn.addEventListener("click", function () { window.location.reload(); });
    }

    const pingBtn = byId("ping-api");
    const pingOutput = byId("api-health-output");
    if (pingBtn) {
      pingBtn.addEventListener("click", async function () {
        const token = String((byId("api-token") || {}).value || "").trim();
        const endpoint = window.location.protocol + "//api.ops.company.internal/v1/health";
        if (!token) { if (pingOutput) pingOutput.textContent = "Provide an Authorization value first."; return; }
        if (pingOutput) pingOutput.textContent = "Pinging " + endpoint + " ...";
        try {
          const resp = await fetch(endpoint, { method: "GET", headers: { Accept: "application/json", Authorization: token } });
          const text = await resp.text();
          if (pingOutput) pingOutput.textContent = "HTTP " + resp.status + "\n" + text;
        } catch (err) {
          if (pingOutput) pingOutput.textContent = "Probe failed: " + (err.message || "unknown");
        }
      });
    }
  }

  // ── Releases ────────────────────────────────────────────────────────────────

  function initReleaseNew() {
    const form = byId("new-release-form");
    const status = byId("form-message");
    if (!form) return;

    form.addEventListener("submit", async function (event) {
      event.preventDefault();
      setStatus(status, "Creating release...", "");
      try {
        await requestJson("/app/releases", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(formData(form))
        });
        window.location.href = "/app/releases";
      } catch (err) {
        setStatus(status, err.message, "error");
      }
    });
  }

  function initReleaseDetail() {
    const wrapper = document.querySelector("[data-release-id]");
    const rid = wrapper ? wrapper.dataset.releaseId : "";
    const status = byId("action-message");

    const approveBtn = byId("approve-btn");
    if (approveBtn) {
      approveBtn.addEventListener("click", async function () {
        const id = approveBtn.dataset.id || rid;
        setStatus(status, "Approving...", "");
        try {
          await requestJson("/app/releases/" + id + "/approve", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
          window.location.reload();
        } catch (err) { setStatus(status, err.message, "error"); }
      });
    }

    const rejectBtn = byId("reject-btn");
    if (rejectBtn) {
      rejectBtn.addEventListener("click", async function () {
        const id = rejectBtn.dataset.id || rid;
        setStatus(status, "Rejecting...", "");
        try {
          await requestJson("/app/releases/" + id + "/reject", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
          window.location.reload();
        } catch (err) { setStatus(status, err.message, "error"); }
      });
    }

    const checkForm = byId("add-check-form");
    const checkStatus = byId("check-message");
    if (checkForm) {
      checkForm.addEventListener("submit", async function (event) {
        event.preventDefault();
        const id = rid || checkForm.dataset.releaseId;
        setStatus(checkStatus, "Adding check...", "");
        try {
          await requestJson("/app/releases/" + id + "/checks", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(formData(checkForm))
          });
          window.location.reload();
        } catch (err) { setStatus(checkStatus, err.message, "error"); }
      });
    }

    const uploadForm = byId("upload-artifacts-form");
    const uploadStatus = byId("artifact-message");
    if (uploadForm) {
      const fileInput = byId("artifact-files");
      const fileList = byId("artifact-file-list");
      const dropzone = uploadForm.querySelector(".artifact-dropzone");

      function fmtSize(n) {
        if (n < 1024) return n + " B";
        if (n < 1024 * 1024) return (n / 1024).toFixed(1) + " KB";
        return (n / (1024 * 1024)).toFixed(2) + " MB";
      }

      function renderFiles() {
        const files = fileInput.files ? Array.from(fileInput.files) : [];
        if (files.length === 0) {
          fileList.hidden = true;
          fileList.innerHTML = "";
          return;
        }
        fileList.hidden = false;
        fileList.innerHTML = files.map(function (f) {
          return '<li class="artifact-file-item">'
            + '<span class="artifact-file-name">' + f.name + '</span>'
            + '<span class="artifact-file-size">' + fmtSize(f.size) + '</span>'
            + '</li>';
        }).join("");
      }

      fileInput.addEventListener("change", renderFiles);

      uploadForm.addEventListener("reset", function () {
        // Defer until after the native reset has cleared the input.
        setTimeout(function () {
          renderFiles();
          setStatus(uploadStatus, "", "");
        }, 0);
      });

      if (dropzone) {
        ["dragenter", "dragover"].forEach(function (evt) {
          dropzone.addEventListener(evt, function (e) {
            e.preventDefault();
            dropzone.classList.add("is-dragover");
          });
        });
        ["dragleave", "dragend", "drop"].forEach(function (evt) {
          dropzone.addEventListener(evt, function () {
            dropzone.classList.remove("is-dragover");
          });
        });
        dropzone.addEventListener("drop", function (e) {
          e.preventDefault();
          if (e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files.length > 0) {
            fileInput.files = e.dataTransfer.files;
            renderFiles();
          }
        });
      }

      uploadForm.addEventListener("submit", async function (event) {
        event.preventDefault();
        const fd = new FormData(uploadForm);

        const files = fd.getAll("artifacts").filter(function (f) {
          return f && typeof f.size === "number" && f.size > 0;
        });
        if (files.length === 0) {
          setStatus(uploadStatus, "Select at least one file to upload.", "error");
          return;
        }
        setStatus(uploadStatus, "Uploading " + files.length + " file(s)...", "");
        try {
          // Do NOT set Content-Type — the browser fills in the multipart
          // boundary automatically when the body is a FormData instance.
          await requestJson("/app/releases/" + rid + "/artifacts", {
            method: "POST",
            body: fd
          });
          window.location.reload();
        } catch (err) { setStatus(uploadStatus, err.message, "error"); }
      });
    }
  }

  // ── Deployments ─────────────────────────────────────────────────────────────

  function initDeploymentNew() {
    const form = byId("new-deployment-form");
    const status = byId("form-message");
    if (!form) return;

    form.addEventListener("submit", async function (event) {
      event.preventDefault();
      setStatus(status, "Creating deployment...", "");
      try {
        await requestJson("/app/deployments", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(formData(form))
        });
        window.location.href = "/app/deployments";
      } catch (err) { setStatus(status, err.message, "error"); }
    });
  }

  function initDeploymentDetail() {
    const wrapper = document.querySelector("[data-deployment-id]");
    const did = wrapper ? wrapper.dataset.deploymentId : "";
    const status = byId("action-message");

    const rollbackBtn = byId("rollback-btn");
    if (rollbackBtn) {
      rollbackBtn.addEventListener("click", async function () {
        const id = rollbackBtn.dataset.id || did;
        if (!confirm("Roll back this deployment?")) return;
        setStatus(status, "Rolling back...", "");
        try {
          await requestJson("/app/deployments/" + id + "/rollback", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
          window.location.reload();
        } catch (err) { setStatus(status, err.message, "error"); }
      });
    }
  }

  // ── Incidents ───────────────────────────────────────────────────────────────

  function initIncidentNew() {
    const form = byId("new-incident-form");
    const status = byId("form-message");
    if (!form) {
      console.log("No form (new-incident-form) found");
      return;
    };

    form.addEventListener("submit", async function (event) {
      event.preventDefault();
      setStatus(status, "Opening incident...", "");
      try {
        await requestJson("/app/incidents", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(formData(form))
        });
        window.location.href = "/app/incidents";
      } catch (err) { setStatus(status, err.message, "error"); }
    });
  }

  function initIncidentDetail() {
    const wrapper = document.querySelector("[data-incident-id]");
    const iid = wrapper ? wrapper.dataset.incidentId : "";
    const status = byId("action-message");

    const eventForm = byId("add-event-form");
    const eventStatus = byId("event-message");
    if (eventForm) {
      eventForm.addEventListener("submit", async function (ev) {
        ev.preventDefault();
        const id = iid || eventForm.dataset.incidentId;
        setStatus(eventStatus, "Adding event...", "");
        try {
          await requestJson("/app/incidents/" + id + "/events", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(formData(eventForm))
          });
          window.location.reload();
        } catch (err) { setStatus(eventStatus, err.message, "error"); }
      });
    }

    const resolveBtn = byId("resolve-btn");
    if (resolveBtn) {
      resolveBtn.addEventListener("click", async function () {
        const id = resolveBtn.dataset.id || iid;
        if (!confirm("Mark this incident as resolved?")) return;
        setStatus(status, "Resolving...", "");
        try {
          await requestJson("/app/incidents/" + id + "/resolve", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
          window.location.reload();
        } catch (err) { setStatus(status, err.message, "error"); }
      });
    }
  }

}

document.addEventListener("DOMContentLoaded", onLoad);