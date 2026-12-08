export type ThemePreference = "system" | "light" | "dark";
export const themeStorageKey = "linekin.theme";

export function initialTheme(storage: Pick<Storage, "getItem"> = localStorage): ThemePreference {
  try {
    const saved = storage.getItem(themeStorageKey);
    return saved === "light" || saved === "dark" ? saved : "system";
  } catch {
    return "system";
  }
}

export function resolveTheme(theme: ThemePreference, systemDark: boolean): "light" | "dark" {
  return theme === "system" ? (systemDark ? "dark" : "light") : theme;
}
