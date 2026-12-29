# Website of Delta

The landing page, made with Next.js, Tailwind CSS, shadcn/ui and an effect after Aceternity UI.

```sh
npm install
npm run dev      # http://localhost:3000
npm run lint
npm run build    # then: npm start
```

## Before it goes online

- `public/downloads/` has the files that the page offers, and `lib/site.ts` their version and sizes,
  the commands to install and remove them, the links and the numbers. For a new version, build Delta on Windows,
  put its `delta.exe` into `dist/`, and run `make package` on Linux in the folder of the editor. It
  needs Docker.
- On Vercel the site knows its own address, which previews in chats and on X need for their picture.
  Anywhere else, set `NEXT_PUBLIC_SITE_URL` to it when you build the site.

## What is where

- `app/`: the page, the colors and fonts (`globals.css`), the icons and the picture for previews.
- `components/`: one file for each section. `delta-glass.tsx` draws the light behind the triangles.
- `assets/shots/`, `public/media/`: the icon and a picture of a new VS Code, for the comparison, and
  pictures and a recording of the real program. Some are cropped.
- `components/ui/`: from shadcn/ui, and `text-generate-effect.tsx` after Aceternity UI.

The numbers in the section about speed were measured for Delta 0.1 and VS Code 1.151 on one laptop.
Measure again before you change the text around them, or when one of the programs has changed a lot.
