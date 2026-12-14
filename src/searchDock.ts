// Fixed elements follow the layout viewport on iOS. The visual viewport
// describes the area still visible after Safari pans and opens the keyboard.
export function followKeyboard(input: HTMLInputElement, field: HTMLElement) {
    const dock = field.closest<HTMLElement>(".search-dock");
    const shell = field.closest<HTMLElement>(".app-shell");
    const viewport = window.visualViewport;
    function place() {
        if (!shell || !dock || !viewport) return;
        const covered = Math.max(0, window.innerHeight - viewport.height - viewport.offsetTop);
        // Ignore small changes from browser chrome and pinch zoom.
        if (Math.abs(viewport.scale - 1) < 0.01 && covered > 80) {
            shell.style.setProperty("--keyboard-inset", Math.round(covered) + "px");
            dock.classList.add("raised");
        } else reset();
    }
    function reset() {
        dock?.classList.remove("raised");
        shell?.style.removeProperty("--keyboard-inset");
    }
    function outside(event: Event) {
        if (!field.contains(event.target as Node)) input.blur();
    }
    // A scroll cancels a touch pointer. Don't dismiss on pointerdown, which
    // would move the tapped control before it can receive the click.
    function tap(event: PointerEvent) {
        if (event.pointerType === "touch" && !dock?.contains(event.target as Node)) outside(event);
    }
    place();
    viewport?.addEventListener("resize", place);
    viewport?.addEventListener("scroll", place);
    document.addEventListener("pointerup", tap, true);
    document.addEventListener("click", outside, true);
    return () => {
        viewport?.removeEventListener("resize", place);
        viewport?.removeEventListener("scroll", place);
        document.removeEventListener("pointerup", tap, true);
        document.removeEventListener("click", outside, true);
        reset();
    };
}
