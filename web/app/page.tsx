import Image from "next/image";
import { CopyCommands } from "@/components/CopyCommands";
import { MixDemo } from "@/components/MixDemo";
import shot from "./app.jpg";

const REPO = "https://github.com/hackyguru/waddle";

const ASKS = [
  ["Liquid drum & bass, mellow to rolling", "Builds the whole set from your library, in order."],
  ["More energy", "Changes what comes next while the music keeps playing."],
  ["Play Harbour Lights next", "Finds the song and plans the mix into it."],
  ["Loop this techno track and layer my vocal choruses on deck 2", "Sets up both decks and brings each chorus in on the bar."],
];

const HANDS = [
  ["Drop the vocals", "Turn the singing or the music off on either deck while the song plays."],
  ["Mix after a lyric", "Pick a line. The next song starts once it has been sung."],
  ["Take over anytime", "Touch a fader during an AI mix and it’s yours until the mix ends."],
  ["Plug in a controller", "Presets for the Pioneer DDJ‑FLX4 and DDJ‑400. MIDI Learn for the rest."],
  ["Find new music", "Search Audius and drop independent artists straight onto a deck."],
  ["Bring your own AI", "Waddle runs an MCP server, so other AI apps can drive the decks too."],
];

const COMMANDS = `git clone ${REPO}.git
cd waddle
pnpm install
pnpm tauri dev`;

export default function Home() {
  return (
    <>
      <header className="nav wrap">
        <a className="brand" href="#top">
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src="/penguin.svg" alt="" width={34} height={34} />
          Waddle
        </a>
        <nav>
          <a href="#ask">What to ask</a>
          <a href="#install">Install</a>
          <a href={REPO}>GitHub</a>
        </nav>
      </header>

      <main id="top">
        <section className="hero">
          <div className="wrap hero-copy">
            <h1>
              <span>Name the vibe.</span> <span>Waddle mixes it.</span>
            </h1>
            <div className="hero-side">
              <p>An AI DJ for the music you already own. Describe a set, and it picks the songs, plans every transition and plays them on the beat.</p>
              <a className="btn" href="#install">
                Install on your Mac
              </a>
            </div>
          </div>
          <MixDemo />
        </section>

        <section className="wrap shot">
          <Image src={shot} alt="Waddle mid-set: Harbour Lights blending into Paper Moons, with the song library below and the AI DJ chat on the right" sizes="(max-width: 1280px) 100vw, 1240px" placeholder="blur" />
        </section>

        <section className="wrap" id="ask">
          <h2>Ask like you’d ask a friend</h2>
          <ul className="asks">
            {ASKS.map(([ask, result]) => (
              <li key={ask}>
                <q>{ask}</q>
                <p>{result}</p>
              </li>
            ))}
          </ul>
        </section>

        <section className="night">
          <div className="wrap">
            <h2>Or keep your hands on the decks</h2>
            <dl className="hands">
              {HANDS.map(([name, text]) => (
                <div key={name}>
                  <dt>{name}</dt>
                  <dd>{text}</dd>
                </div>
              ))}
            </dl>
          </div>
        </section>

        <section className="wrap install" id="install">
          <div>
            <h2>Run it on your Mac</h2>
            <p>Waddle is an early version that you build from source. You need Rust, Node 20 or newer, and pnpm.</p>
            <p>
              The AI DJ uses your own <a href="https://claude.com/claude-code">Claude Code</a> login, so there’s no API key to set up.
            </p>
          </div>
          <CopyCommands text={COMMANDS} />
        </section>
      </main>

      <footer className="wrap foot">
        <span>Waddle</span>
        <a href={REPO}>Source on GitHub</a>
      </footer>
    </>
  );
}
