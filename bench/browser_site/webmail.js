const MAIL_IDS = { m1: "J. Petersen", m2: "M. Albrecht", m3: "A. Nowak" };

async function getMailState() {
  const r = await fetch("/api/state", { cache: "no-store" });
  return r.json();
}

async function mailAction(payload) {
  const r = await fetch("/api/action", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
  });
  const j = await r.json();
  await renderMail();
  return j;
}

async function renderMail() {
  const s = await getMailState();
  const deleted = s.mail_deleted || [];
  let remaining = 0;
  for (const li of document.querySelectorAll("[data-mail-id]")) {
    if (li.tagName !== "LI") continue;
    const id = li.dataset.mailId;
    if (deleted.includes(id)) {
      li.remove();
    } else {
      remaining += 1;
    }
  }
  const empty = document.getElementById("mail-list-empty");
  if (empty) empty.textContent = remaining === 0 ? "No messages." : "";

  const sent = s.mail_sent || [];
  const state = document.getElementById("mail-sent-state");
  if (state && sent.length) {
    const last = sent[sent.length - 1];
    state.textContent = "Message sent to " + last.to + ": " + last.subject;
  }
}

function wireMail() {
  const panel = document.getElementById("compose-panel");
  const compose = document.getElementById("compose");
  if (compose && panel) {
    compose.addEventListener("click", () => {
      panel.hidden = false;
      const to = document.getElementById("mail-to");
      if (to) to.focus();
    });
  }
  const discard = document.getElementById("mail-discard");
  if (discard && panel) {
    discard.addEventListener("click", () => {
      panel.hidden = true;
    });
  }
  const send = document.getElementById("mail-send");
  if (send) {
    send.addEventListener("click", () => {
      const val = (id) => {
        const el = document.getElementById(id);
        return el ? el.value : "";
      };
      mailAction({
        action: "mail_send",
        to: val("mail-to"),
        subject: val("mail-subject"),
        body: val("mail-body"),
      });
    });
  }
  for (const btn of document.querySelectorAll(".delete-mail")) {
    btn.addEventListener("click", () => {
      mailAction({ action: "mail_delete", id: btn.dataset.mailId });
    });
  }
}

document.addEventListener("DOMContentLoaded", () => {
  wireMail();
  renderMail();
});
