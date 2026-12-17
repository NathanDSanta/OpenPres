# OpenPres website

The site at https://nathandsanta.github.io/OpenPres/ (GitHub Pages, from this branch).
Plain HTML, CSS and a little JavaScript: no build step. The screenshots in `img/` come from
a simulated session of the app (public-domain hymns and Bibles, test pictures for cameras).

- `index.html`: the home page and the downloads (each repository's latest release, found by `site.js`).
- `guides.html`, `faq.html`, `problems.html`: how OpenPres works, the questions people ask, and
  what to do when something doesn't work. Their pictures are in `img/guide/`.
- `downloads/`: the user guide as PDF, in English and Spanish. They live only here, not in the
  releases or the code branches.
- `manager/`: the manager page. It opens a server's interface from `openpres.local` (servers
  answer to that name while they let other devices connect), a typed address, or one opened
  before (remembered in that browser).
