// Download buttons: each repository's latest release files (named for what they are, see
// scripts/release/assets.mjs), and the visitor's system first.
(async () => {
  const MAIN = "NathanDSanta/OpenPres";
  const ua = navigator.userAgent;
  const os = /Windows/i.test(ua) ? "windows" : /Linux|X11/i.test(ua) && !/Android/i.test(ua) ? "linux" : null;
  const mine = os && document.querySelector(`.dl[data-os="${os}"]`);
  if (mine) mine.classList.add("mine");

  const links = [...document.querySelectorAll("[data-asset]")];
  const repos = [...new Set(links.map((a) => a.dataset.repo || MAIN))];
  links.forEach((a) => (a.href = `https://github.com/${a.dataset.repo || MAIN}/releases/latest`));
  await Promise.all(
    repos.map(async (repo) => {
      try {
        const res = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, { headers: { Accept: "application/vnd.github+json" } });
        if (!res.ok) throw new Error(res.status);
        const release = await res.json();
        const version = release.tag_name.replace(/^v/, "");
        links
          .filter((a) => (a.dataset.repo || MAIN) === repo)
          .forEach((a) => {
            const asset = release.assets.find((x) => x.name.endsWith(a.dataset.asset));
            if (asset) {
              a.href = asset.browser_download_url;
              a.title = `${asset.name} · ${(asset.size / 1048576).toFixed(0)} MB`;
            } else {
              a.classList.add("disabled");
              a.title = "Not in this release";
            }
          });
        if (repo !== MAIN) return;
        document.getElementById("release-line").textContent = `OpenPres ${version}, released ${new Date(release.published_at).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" })}.`;
        const primary = mine?.querySelector(".btn-primary:not(.disabled)");
        const hero = document.getElementById("hero-download");
        if (primary) {
          hero.href = primary.href;
          hero.textContent = `Download for ${{ windows: "Windows", linux: "Linux" }[os]}`;
        }
        document.getElementById("hero-note").textContent = `Version ${version} · Windows and Linux`;
      } catch {
        // Offline, or GitHub's limit: those buttons go to the release page.
      }
    }),
  );
})();
