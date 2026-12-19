const STATUS_EN = { in_transit: "In transit", shipped: "Shipped", delivered: "Delivered" };
const STATUS_DE = { in_transit: "Unterwegs", shipped: "Versandt", delivered: "Geliefert" };

async function getState() {
  const r = await fetch("/api/state", { cache: "no-store" });
  return r.json();
}

async function act(payload) {
  const r = await fetch("/api/action", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
  });
  const j = await r.json();
  await render();
  return j;
}

async function render() {
  const s = await getState();

  const cartList = document.getElementById("cart-list");
  if (cartList) {
    cartList.replaceChildren();
    if (!s.cart.length) {
      const li = document.createElement("li");
      li.id = "cart-empty";
      li.textContent = "Cart is empty.";
      cartList.appendChild(li);
    }
    for (const item of s.cart) {
      const li = document.createElement("li");
      li.className = "cart-item";
      const name = document.createElement("span");
      name.textContent = item;
      const btn = document.createElement("button");
      btn.className = "remove secondary";
      btn.textContent = "Entfernen";
      btn.dataset.item = item;
      btn.addEventListener("click", () => act({ action: "remove", item }));
      li.appendChild(name);
      li.appendChild(btn);
      cartList.appendChild(li);
    }
  }

  const cartCount = document.getElementById("cart-count");
  if (cartCount) cartCount.textContent = String(s.cart.length);

  const checkoutState = document.getElementById("checkout-state");
  if (checkoutState) {
    checkoutState.textContent = s.checked_out
      ? "Order placed for: " + (s.checked_out_items || []).join(", ")
      : "";
  }

  const confirmState = document.getElementById("confirm-state");
  if (confirmState) {
    confirmState.textContent = s.confirmed
      ? "Order confirmed. Confirmation code: " + s.confirm_code
      : "";
  }

  for (const row of document.querySelectorAll("[data-order-row]")) {
    const id = row.dataset.orderRow;
    const status = s.orders[id] || "unknown";
    const cell = row.querySelector(".order-status");
    if (cell) cell.textContent = STATUS_EN[status] || status;
    const actionCell = row.querySelector(".order-action");
    if (actionCell) {
      actionCell.replaceChildren();
      if (status === "in_transit") {
        const b = document.createElement("button");
        b.textContent = "Mark " + id + " as shipped";
        b.addEventListener("click", () => act({ action: "mark_shipped", order: id }));
        actionCell.appendChild(b);
      }
    }
  }

  for (const row of document.querySelectorAll("[data-bestellung-row]")) {
    const id = row.dataset.bestellungRow;
    const status = s.orders[id] || "unknown";
    const cell = row.querySelector(".order-status");
    if (cell) cell.textContent = STATUS_DE[status] || status;
    const actionCell = row.querySelector(".order-action");
    if (actionCell) {
      actionCell.replaceChildren();
      if (status === "in_transit") {
        const b = document.createElement("button");
        b.textContent = "Als geliefert markieren";
        b.addEventListener("click", () => act({ action: "mark_delivered", order: id }));
        actionCell.appendChild(b);
      }
    }
  }

  const nameInput = document.getElementById("display_name");
  if (nameInput && document.activeElement !== nameInput) nameInput.value = s.display_name || "";
  const nameSaved = document.getElementById("name-saved");
  if (nameSaved && s.name_saved_at) nameSaved.textContent = "Saved name: " + s.display_name;

  const noteInput = document.getElementById("note");
  if (noteInput && document.activeElement !== noteInput) noteInput.value = s.note || "";
  const noteSaved = document.getElementById("note-saved");
  if (noteSaved && s.note_saved_at) noteSaved.textContent = "Saved note: " + s.note;

  const bemerkungInput = document.getElementById("bemerkung");
  if (bemerkungInput && document.activeElement !== bemerkungInput) bemerkungInput.value = s.bemerkung || "";
  const bemerkungSaved = document.getElementById("bemerkung-saved");
  if (bemerkungSaved && s.bemerkung_saved_at) bemerkungSaved.textContent = "Gespeichert: " + s.bemerkung;
}

function wireButtons() {
  const bind = (id, fn) => {
    const b = document.getElementById(id);
    if (b) b.addEventListener("click", fn);
  };
  bind("add-kaffee", () => act({ action: "add", item: "Kaffee" }));
  bind("add-tee", () => act({ action: "add", item: "Tee" }));
  bind("checkout", () => act({ action: "checkout" }));
  bind("confirm-order", () => act({ action: "confirm" }));
  bind("save-name", () => {
    const input = document.getElementById("display_name");
    act({ action: "save_name", value: input ? input.value : "" });
  });
  bind("save-note", () => {
    const input = document.getElementById("note");
    act({ action: "save_note", value: input ? input.value : "" });
  });
  bind("save-bemerkung", () => {
    const input = document.getElementById("bemerkung");
    act({ action: "save_bemerkung", value: input ? input.value : "" });
  });
}

document.addEventListener("DOMContentLoaded", () => {
  wireButtons();
  render();
});
