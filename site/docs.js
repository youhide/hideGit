// hideGit documentation pages: the header, and where you are in the page.

const nav = document.querySelector(".nav");
const onScroll = () => nav.classList.toggle("scrolled", scrollY > 12);
addEventListener("scroll", onScroll, { passive: true });
onScroll();

// On a phone the page list starts folded, above the text.
const side = document.querySelector(".docs-side details");
if (side && matchMedia("(max-width: 900px)").matches) side.open = false;

// The section being read, marked in the sidebar.
const links = new Map(
  [...document.querySelectorAll(".docs-side .toc a")].map((a) => [decodeURIComponent(a.hash.slice(1)), a]),
);
const headings = [...links.keys()].map((id) => document.getElementById(id)).filter(Boolean);
if (headings.length) {
  const mark = () => {
    let current = headings[0];
    for (const heading of headings) {
      if (heading.getBoundingClientRect().top < 140) current = heading;
    }
    links.forEach((a, id) => a.classList.toggle("here", id === current.id));
  };
  addEventListener("scroll", mark, { passive: true });
  mark();
}
