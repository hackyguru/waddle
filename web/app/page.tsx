import Image from "next/image";
import { Bento } from "@/components/Bento";
import { CopyCommands } from "@/components/CopyCommands";
import { MixDemo } from "@/components/MixDemo";
import { Scramble } from "@/components/Scramble";
import shot from "./app.jpg";

const REPO = "https://github.com/hackyguru/waddle";

const DMG = `${REPO}/releases/latest/download/Waddle-apple-silicon.dmg`;

const ASKS = [
  ["Liquid drum & bass, mellow to rolling", "Builds the whole set from your library, in order."],
  ["More energy", "Changes what comes next while the music keeps playing."],
  ["Play Harbour Lights next", "Finds the song and plans the mix into it."],
  ["Loop this techno track and layer my vocal choruses on deck 2", "Sets up both decks and brings each chorus in on the bar."],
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
        <p className="lead"><strong>your ai dj copilot.</strong> tell it the vibe and it mixes your songs live. grab the decks whenever you want.</p>
        <div className="actions">
          <a className="btn main" href={DMG}>
            Download for Mac
          </a>
          <a className="btn" href={REPO}>
            GitHub
          </a>
        </div>
        <p className="needs">Apple silicon, macOS 13.3 or newer</p>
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
        <Bento />
        <p className="more">It also plays independent artists from Audius, and lets other AI apps drive the decks over MCP.</p>
      </section>

      <section className="wrap install" id="install">
        <Title>install</Title>
        <div className="install-row">
          <div>
            <p>
              <a href={DMG}>Download Waddle</a>, open it and drag it to Applications. It’s an early version.
            </p>
            <p>
              The AI DJ uses your own <a href="https://claude.com/claude-code">Claude Code</a> login, so there’s no API key to set up.
            </p>
            <p>To build it from source instead, you need Rust, Node 20 or newer, and pnpm.</p>
          </div>
          <CopyCommands text={COMMANDS} />
        </div>
      </section>

      <footer className="wrap fine">Pioneer DJ is a trademark of Pioneer Corporation. Waddle isn’t affiliated with or endorsed by Pioneer or AlphaTheta.</footer>
    </main>
  );
}
