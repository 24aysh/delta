# Website of Delta

The landing page, made with Next.js, Tailwind CSS, shadcn/ui and an effect after Aceternity UI.

```sh
npm install
npm run dev      # http://localhost:3000
npm run lint
npm run build    # then: npm start
```

## Before it goes online

- `lib/site.ts` has the links and the numbers. `downloads.linux` and `downloads.windows` are empty:
  the buttons then say that the download is not there yet. With an address they become normal links.
- Set `NEXT_PUBLIC_SITE_URL` to the address of the site when you build it. Previews in chats and on X
  need it for their picture.

## What is where

- `app/`: the page, the colors and fonts (`globals.css`), the icons and the picture for previews.
- `components/`: one file for each section. `delta-glass.tsx` draws the light behind the triangles.
- `assets/shots/`, `public/media/`: the icon and a picture of a new VS Code, for the comparison, and
  pictures and a recording of the real program. Some are cropped.
- `components/ui/`: from shadcn/ui, and `text-generate-effect.tsx` after Aceternity UI.

The numbers in the section about speed were measured for Delta 0.1 and VS Code 1.151 on one laptop.
Measure again before you change the text around them, or when one of the programs has changed a lot.
