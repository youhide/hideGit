// hideGit website: release links, OS detection and a little motion.
const REPO = "youhide/hideGit";

const nav = document.querySelector(".nav");
const onScroll = () => nav.classList.toggle("scrolled", scrollY > 12);
addEventListener("scroll", onScroll, { passive: true });
onScroll();

// Fade sections in as they arrive.
const observer = new IntersectionObserver(
  (entries) => entries.forEach((e) => e.isIntersecting && (e.target.classList.add("in"), observer.unobserve(e.target))),
  { rootMargin: "0px 0px -8% 0px" },
);
document.querySelectorAll(".reveal").forEach((el) => observer.observe(el));

// The hero window straightens up as you scroll to it.
const tilt = document.querySelector("[data-tilt] .window");
if (tilt && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
  const update = () => {
    const t = Math.min(1, scrollY / 420);
    tilt.style.transform = `rotateX(${14 * (1 - t)}deg) scale(${0.96 + 0.04 * t})`;
  };
  addEventListener("scroll", update, { passive: true });
  update();
}

// A light that follows the pointer over the feature cards.
document.querySelectorAll(".card").forEach((card) =>
  card.addEventListener("pointermove", (e) => {
    const r = card.getBoundingClientRect();
    card.style.setProperty("--mx", `${e.clientX - r.left}px`);
    card.style.setProperty("--my", `${e.clientY - r.top}px`);
  }),
);

// Dracula and Alucard, one at a time.
const themeImg = document.querySelector("[data-theme-img]");
document.querySelectorAll("[data-theme-shot]").forEach((button) =>
  button.addEventListener("click", () => {
    document.querySelectorAll("[data-theme-shot]").forEach((b) => b.setAttribute("aria-selected", b === button));
    const next = button.dataset.themeShot;
    if (themeImg.getAttribute("src") === next) return;
    themeImg.classList.add("fading");
    const img = new Image();
    img.onload = () => { themeImg.src = next; themeImg.classList.remove("fading"); };
    img.src = next;
  }),
);

// Which system is this?
function detectOS() {
  const p = (navigator.userAgentData?.platform || navigator.platform || navigator.userAgent).toLowerCase();
  if (p.includes("mac") || /iphone|ipad/.test(navigator.userAgent.toLowerCase())) return "mac";
  if (p.includes("win")) return "win";
  if (p.includes("linux") || p.includes("x11")) return "linux";
  return null;
}
const os = detectOS();
const osNames = { mac: "macOS", win: "Windows", linux: "Linux" };
if (os) {
  const card = document.querySelector(`.dl[data-os="${os}"]`);
  card?.classList.add("mine");
  document.querySelector("[data-primary-label]").textContent = `Download for ${osNames[os]}`;
  // The card links to the newest file already; the main button downloads it too.
  if (card) document.querySelector("[data-primary-download]").href = card.href;
}

// Every release so far is a pre-release, and GitHub's "latest" skips those. So
// the links go to the releases page until the list says which files are newest.
const matchers = {
  mac: (n) => n.endsWith("-macos-universal.dmg") || n.endsWith("-macos-universal.zip"),
  windows: (n) => n.endsWith("-windows-x86_64-setup.exe") || n.endsWith("-windows-x86_64.zip"),
  appimage: (n) => n.endsWith("-x86_64.AppImage"),
  deb: (n) => n.endsWith("_amd64.deb"),
  rpm: (n) => n.endsWith(".x86_64.rpm"),
  tar: (n) => n.endsWith("-linux-x86_64.tar.gz"),
};
const osAsset = { mac: "mac", win: "windows", linux: "appimage" };

fetch(`https://api.github.com/repos/${REPO}/releases?per_page=5`)
  .then((r) => (r.ok ? r.json() : Promise.reject(r.status)))
  .then((releases) => {
    const release = releases.find((r) => !r.draft && r.assets.length);
    if (!release) return;
    // An installer is offered before an archive when a release has both.
    const find = (kind) => {
      const found = release.assets.filter((a) => matchers[kind](a.name));
      return (found.find((a) => !a.name.endsWith(".zip")) || found[0])?.browser_download_url;
    };
    document.querySelectorAll("[data-asset]").forEach((el) => {
      const url = find(el.dataset.asset);
      if (url) el.href = url;
    });
    document.querySelectorAll("[data-asset-link]").forEach((el) => {
      const url = find(el.dataset.assetLink);
      if (url) el.href = url;
      el.closest("[data-optional]")?.toggleAttribute("hidden", !url);
    });
    const version = release.tag_name;
    document.querySelector("[data-release-label]").textContent = `hideGit ${version} is out`;
    document.querySelector("[data-release-pill]").href = release.html_url;
    document.querySelector("[data-version-note]").textContent = `Version ${version.replace(/^v/, "")}, free and open source. Pick your system.`;
    // The .dmg is signed and notarized; the .zip that came before it is neither.
    document.querySelector("[data-mac-unsigned]").hidden = !find("mac")?.endsWith(".zip");
    const primary = os && find(osAsset[os]);
    if (primary) document.querySelector("[data-primary-download]").href = primary;
  })
  .catch(() => {});

fetch(`https://api.github.com/repos/${REPO}`)
  .then((r) => (r.ok ? r.json() : Promise.reject()))
  .then((repo) => {
    if (!repo.stargazers_count) return;
    const el = document.querySelector("[data-stars]");
    el.textContent = `★ ${repo.stargazers_count.toLocaleString()}`;
    el.hidden = false;
  })
  .catch(() => {});
