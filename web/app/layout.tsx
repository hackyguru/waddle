import type { Metadata, Viewport } from "next";
import { Instrument_Sans, Unbounded } from "next/font/google";
import "./globals.css";

const display = Unbounded({ subsets: ["latin"], variable: "--display" });
const body = Instrument_Sans({ subsets: ["latin"], variable: "--body" });

const host = process.env.VERCEL_PROJECT_PRODUCTION_URL;

export const metadata: Metadata = {
  metadataBase: new URL(host ? `https://${host}` : "http://localhost:3000"),
  title: "Waddle: an AI DJ for your own music",
  description: "Describe the set you want. Waddle picks songs from your library, plans every transition and mixes them on the beat.",
  openGraph: { type: "website", siteName: "Waddle" },
  twitter: { card: "summary_large_image" },
};

export const viewport: Viewport = { themeColor: "#eef3f5" };

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en" className={`${display.variable} ${body.variable}`}>
      <body>{children}</body>
    </html>
  );
}
