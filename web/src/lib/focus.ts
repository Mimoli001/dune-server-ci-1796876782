const FOCUSABLE = [
  'a[href]',
  'area[href]',
  'button',
  'input',
  'select',
  'textarea',
  'iframe',
  'audio[controls]',
  'video[controls]',
  '[contenteditable="true"]',
  '[tabindex]',
].join(',');

function isHidden(element: HTMLElement) {
  if (element.closest('[hidden], [aria-hidden="true"], [inert]')) return true;
  const closedDetails = element.closest('details:not([open])');
  if (closedDetails && !element.closest('summary')) return true;
  for (let current: HTMLElement | null = element; current; current = current.parentElement) {
    const style = window.getComputedStyle(current);
    if (style.display === 'none' || style.visibility === 'hidden') return true;
  }
  return false;
}

/** Return currently enabled, visible, keyboard-focusable elements in DOM order. */
export function focusableElements(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE)).filter((element) => (
    element.tabIndex >= 0
    && !element.matches(':disabled')
    && !isHidden(element)
  ));
}

export function trapTabKey(event: KeyboardEvent, container: HTMLElement) {
  if (event.key !== 'Tab') return;
  const elements = focusableElements(container);
  if (!elements.length) {
    event.preventDefault();
    container.focus();
    return;
  }
  const first = elements[0];
  const last = elements[elements.length - 1];
  const active = document.activeElement;
  if (event.shiftKey && (active === first || !container.contains(active))) {
    event.preventDefault();
    last.focus();
  } else if (!event.shiftKey && (active === last || !container.contains(active))) {
    event.preventDefault();
    first.focus();
  }
}

interface InertSnapshot {
  element: HTMLElement;
  inert: boolean;
  ariaHidden: string | null;
  users: number;
}

const inertSnapshots = new Map<HTMLElement, InertSnapshot>();

/** Reference-counted inert guard, safe for nested drawers and dialogs. */
export function makeInert(element: HTMLElement): () => void {
  let snapshot = inertSnapshots.get(element);
  if (snapshot) {
    snapshot.users += 1;
  } else {
    snapshot = {
      element,
      inert: element.inert ?? false,
      ariaHidden: element.getAttribute('aria-hidden'),
      users: 1,
    };
    inertSnapshots.set(element, snapshot);
    element.inert = true;
    element.setAttribute('aria-hidden', 'true');
  }

  let released = false;
  return () => {
    if (released) return;
    released = true;
    const current = inertSnapshots.get(element);
    if (!current) return;
    current.users -= 1;
    if (current.users > 0) return;
    element.inert = current.inert;
    if (current.ariaHidden === null) element.removeAttribute('aria-hidden');
    else element.setAttribute('aria-hidden', current.ariaHidden);
    inertSnapshots.delete(element);
  };
}

export function restoreFocus(element: HTMLElement | null, fallback?: HTMLElement | null) {
  const target = element?.isConnected && !isHidden(element) ? element : fallback;
  target?.focus({ preventScroll: true });
}
