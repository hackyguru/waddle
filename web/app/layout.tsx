import type { Metadata, Viewport } from "next";
import { Navbar } from "@/components/Navbar";
import "./globals.css";
import "./bento.css";

export const metadata: Metadata = {
  metadataBase: new URL("https://waddle.hackyguru.com"),
  alternates: { canonical: "/" },
  title: "waddle | an ai dj for your own music",
  description: "Name the vibe. Waddle picks songs from your library, plans every transition and plays them on the beat.",
  openGraph: { type: "website", siteName: "hackyguru", url: "/" },
  twitter: { card: "summary_large_image", creator: "@hackyguru" },
};

export const viewport: Viewport = { themeColor: "#121212", colorScheme: "dark" };

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en">
      <body>
        <Navbar />
        {children}
      </body>
    </html>
  );
}
