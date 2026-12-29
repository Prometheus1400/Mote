// The list of versions in the bar of every page, and a note on pages that are
// not of the newest release. build_site.py puts MOTE_DOCS in front of this, and adds
// it to every version, so it may only count on what mdBook itself draws.
(() => {
    const { root, versions } = MOTE_DOCS;
    const newest = versions[0];

    // /Mote/v0.2.0/usage.html is the page usage.html of v0.2.0, and
    // /Mote/usage.html that of the newest release.
    const parts = location.pathname.slice(root.length).split("/");
    const named = versions.find((version) => version.path === parts[0]);
    const current = named || newest;
    const page = (named ? parts[1] : parts[0]) || "index.html";

    // The newest release has the short address. A page that a version does not
    // have leads to its first page.
    const address = (version) => {
        const folder = version === newest && version.path !== "dev" ? root : `${root}${version.path}/`;
        return folder + (version.pages.includes(page) && page !== "index.html" ? page : "");
    };

    const start = () => {
        const list = document.createElement("select");
        list.setAttribute("aria-label", "Version of Mote");
        list.title = "Version of Mote";
        list.style.cssText =
            "align-self: center; margin: 0 8px; padding: 2px 4px; font-size: 1.4rem;" +
            "color: var(--fg); background: var(--bg); border: 1px solid var(--table-border-color); border-radius: 3px;";
        for (const version of versions) {
            const note = version === newest && version.path !== "dev" ? " (newest)" : "";
            list.add(new Option(version.name + note, version.path, false, version === current));
        }
        list.addEventListener("change", () => {
            const chosen = versions.find((version) => version.path === list.value);
            // A heading may not be there in another version. The page then opens at its top.
            location.href = address(chosen) + location.hash;
        });
        // Going back can bring the page with the choice that left it.
        addEventListener("pageshow", () => (list.value = current.path));
        document.querySelector(".right-buttons")?.prepend(list);

        if (current === newest) return;
        const note = document.createElement("p");
        note.setAttribute("role", "note");
        note.style.cssText =
            "margin: 1em 0; padding: 0.6em 1em; border-inline-start: 4px solid var(--links); background: var(--quote-bg);";
        note.append(
            current.path === "dev"
                ? "This page is about changes that are in no release yet. "
                : `This page is about Mote ${current.name}, an older release. `,
        );
        const link = document.createElement("a");
        link.href = address(newest);
        const same = newest.pages.includes(page);
        link.textContent = `${same ? "See it for" : "Go to the manual of"} ${newest.name}, the newest release`;
        note.append(link, ".");
        document.querySelector("main")?.prepend(note);
    };

    if (document.readyState === "loading") addEventListener("DOMContentLoaded", start);
    else start();
})();
