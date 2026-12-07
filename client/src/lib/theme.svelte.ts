export type Theme = "dark" | "light";

const STORAGE_KEY = "home-butler:theme";

function detectInitialTheme(): Theme {
  if (typeof window === "undefined") {
    return "dark";
  }
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    if (saved === "light" || saved === "dark") {
      return saved;
    }
  } catch {
    // Ignore storage access errors in restricted contexts.
  }
  if (
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-color-scheme: light)").matches
  ) {
    return "light";
  }
  return "dark";
}

export function createThemeState() {
  let current = $state<Theme>(detectInitialTheme());

  function apply(next: Theme) {
    current = next;
    if (typeof document !== "undefined") {
      document.documentElement.dataset.theme = next;
    }
    try {
      window.localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // Ignore storage access errors.
    }
  }

  function toggle() {
    apply(current === "dark" ? "light" : "dark");
  }

  return {
    get current() {
      return current;
    },
    apply,
    toggle,
  };
}
