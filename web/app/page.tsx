import Image from "next/image";
import { CopyCommands } from "@/components/CopyCommands";
import { MixDemo } from "@/components/MixDemo";
import { Scramble } from "@/components/Scramble";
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

function Title({ children }: { children: string }) {
  return (
    <h2>
      <span aria-hidden="true">{"//"}</span>
      {children}
    </h2>
  );
}

export default function Home() {
  return (
    <main>
      <section className="wrap hero">
        <h1>
          <Scramble text="waddle" />
        </h1>
        <p className="lead">an ai dj for the music you already own. name the vibe, and it picks the songs, plans every transition and plays them on the beat.</p>
        <div className="actions">
          <a className="btn main" href="#install">
            Install on your Mac
          </a>
          <a className="btn" href={REPO}>
            GitHub
          </a>
        </div>
      </section>

      <MixDemo />

      <section className="wrap">
        <div className="shot">
          <Image src={shot} alt="Waddle mid-set: Harbour Lights blending into Paper Moons, with the song library below and the AI DJ chat on the right" sizes="(max-width: 1280px) 100vw, 1184px" placeholder="blur" />
        </div>
      </section>

      <section className="wrap" id="ask">
        <Title>what to ask</Title>
        <ul className="cards">
          {ASKS.map(([ask, result]) => (
            <li key={ask}>
              <h3>“{ask}”</h3>
              <p>{result}</p>
            </li>
          ))}
        </ul>
      </section>

      <section className="wrap">
        <Title>hands on the decks</Title>
        <ul className="cards three">
          {HANDS.map(([name, text]) => (
            <li key={name}>
              <h3>{name}</h3>
              <p>{text}</p>
            </li>
          ))}
        </ul>
      </section>

      <section className="wrap install" id="install">
        <Title>install</Title>
        <div className="install-row">
          <div>
            <p>Waddle is an early version that you build from source. You need a Mac with Rust, Node 20 or newer, and pnpm.</p>
            <p>
              The AI DJ uses your own <a href="https://claude.com/claude-code">Claude Code</a> login, so there’s no API key to set up.
            </p>
          </div>
          <CopyCommands text={COMMANDS} />
        </div>
      </section>
    </main>
  );
}
