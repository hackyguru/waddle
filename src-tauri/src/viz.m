// Music-visualizer video of a recorded mix: reads the mix WAV, draws a spectrum ring, an
// oscilloscope line and zooming trails tinted by whichever deck is on air, with the playing
// track's title, and encodes H.264 + AAC to an MP4. Runs offline, faster than real time.
#import <Foundation/Foundation.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreText/CoreText.h>
#import <Accelerate/Accelerate.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>
#include <math.h>

#pragma clang diagnostic ignored "-Wdeprecated-declarations"

typedef struct {
    double t;
    const char *title;
    const char *artist;
} WaddleVizCue;

static void put_err(char *err, int len, NSString *msg) {
    if (err && len > 0) snprintf(err, (size_t)len, "%s", msg.UTF8String ?: "unknown error");
}

// ---- WAV (32-bit float stereo, as recorder.rs writes it), memory-mapped

typedef struct {
    const float *pcm; // interleaved L R
    size_t frames;
    int sr;
    void *map;
    size_t maplen;
} Wav;

static const char *wav_open(const char *path, Wav *w) {
    int fd = open(path, O_RDONLY);
    if (fd < 0) return "couldn't open the recording";
    struct stat st;
    fstat(fd, &st);
    size_t len = (size_t)st.st_size;
    if (len < 44) { close(fd); return "the recording is empty"; }
    void *m = mmap(NULL, len, PROT_READ, MAP_PRIVATE, fd, 0);
    close(fd);
    if (m == MAP_FAILED) return "couldn't read the recording";
    const uint8_t *b = m;
    if (memcmp(b, "RIFF", 4) || memcmp(b + 8, "WAVE", 4)) { munmap(m, len); return "not a WAV file"; }
    size_t off = 12, data = 0;
    int fmt = 0, ch = 0, bits = 0, sr = 0;
    while (off + 8 <= len) {
        uint32_t sz;
        memcpy(&sz, b + off + 4, 4);
        if (!memcmp(b + off, "fmt ", 4) && off + 24 <= len) {
            fmt = b[off + 8] | b[off + 9] << 8;
            ch = b[off + 10] | b[off + 11] << 8;
            memcpy(&sr, b + off + 12, 4);
            bits = b[off + 22] | b[off + 23] << 8;
        } else if (!memcmp(b + off, "data", 4)) {
            data = off + 8;
            break;
        }
        off += 8 + sz + (sz & 1);
    }
    if (!data || fmt != 3 || ch != 2 || bits != 32 || sr <= 0) { munmap(m, len); return "unexpected WAV format"; }
    w->pcm = (const float *)(b + data);
    w->frames = (len - data) / 8; // the header's size can be stale after a crash; trust the file
    w->sr = sr;
    w->map = m;
    w->maplen = len;
    return NULL;
}

// ---- analysis

#define FFT_LOG2 11
#define FFT_N (1 << FFT_LOG2)
#define BANDS 64
#define SCOPE 900

typedef struct {
    FFTSetup setup;
    float window[FFT_N], buf[FFT_N], re[FFT_N / 2], im[FFT_N / 2], mag[FFT_N / 2];
    int lo[BANDS], hi[BANDS];
    float tilt[BANDS];
    float bands[BANDS], peaks[BANDS];
    float bass, bass_slow, pulse;
} Analyzer;

static void analyzer_init(Analyzer *a, int sr) {
    memset(a, 0, sizeof *a);
    a->setup = vDSP_create_fftsetup(FFT_LOG2, FFT_RADIX2);
    vDSP_hann_window(a->window, FFT_N, vDSP_HANN_NORM);
    double f0 = 35, f1 = fmin(16000, sr * 0.45);
    for (int i = 0; i < BANDS; i++) {
        double fa = f0 * pow(f1 / f0, (double)i / BANDS), fb = f0 * pow(f1 / f0, (double)(i + 1) / BANDS);
        int ka = (int)floor(fa * FFT_N / sr), kb = (int)ceil(fb * FFT_N / sr);
        if (ka < 1) ka = 1;
        if (kb <= ka) kb = ka + 1;
        if (kb > FFT_N / 2) kb = FFT_N / 2;
        a->lo[i] = ka;
        a->hi[i] = kb;
        a->tilt[i] = 3.0f * (float)log2(sqrt(fa * fb) / 1000.0); // highs carry less energy: lift them
    }
}

/// Analyze the window centred on frame `at`.
static void analyze(Analyzer *a, const Wav *w, long at) {
    for (int i = 0; i < FFT_N; i++) {
        long k = at - FFT_N / 2 + i;
        a->buf[i] = (k >= 0 && (size_t)k < w->frames) ? 0.5f * (w->pcm[2 * k] + w->pcm[2 * k + 1]) : 0;
    }
    vDSP_vmul(a->buf, 1, a->window, 1, a->buf, 1, FFT_N);
    DSPSplitComplex z = {a->re, a->im};
    vDSP_ctoz((const DSPComplex *)a->buf, 2, &z, 1, FFT_N / 2);
    vDSP_fft_zrip(a->setup, &z, 1, FFT_LOG2, FFT_FORWARD);
    a->im[0] = 0;
    vDSP_zvmags(&z, 1, a->mag, 1, FFT_N / 2);
    const float ref = (float)FFT_N * (float)FFT_N / 4.0f; // full-scale sine
    float bass = 0;
    int nb = 0;
    for (int i = 0; i < BANDS; i++) {
        float m = 0;
        for (int k = a->lo[i]; k < a->hi[i]; k++) m = fmaxf(m, a->mag[k]);
        float db = 10.0f * log10f(m / ref + 1e-12f) + a->tilt[i];
        float v = fminf(1, fmaxf(0, (db + 50.0f) / 46.0f));
        a->bands[i] = fmaxf(v, a->bands[i] * 0.84f);
        a->peaks[i] = fmaxf(a->bands[i], a->peaks[i] - 0.011f);
        if (i < 9) { bass += v; nb++; }
    }
    bass /= nb;
    a->bass = bass;
    a->bass_slow = a->bass_slow * 0.97f + bass * 0.03f;
    float kick = fminf(1, fmaxf(0, (bass - a->bass_slow) * 4.0f));
    a->pulse = fmaxf(kick, a->pulse * 0.86f);
}

// ---- drawing

typedef struct {
    float r, g, b;
} RGB;
static const RGB DECK_A = {0.22f, 0.74f, 0.97f}, DECK_B = {0.96f, 0.45f, 0.71f}, ACCENT = {0.55f, 0.49f, 1.0f};
static RGB mix(RGB a, RGB b, float t) { return (RGB){a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t}; }

static CGContextRef make_ctx(void *data, size_t w, size_t h, size_t stride, CGColorSpaceRef cs) {
    return CGBitmapContextCreate(data, w, h, 8, stride, cs, kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
}

static void draw_text(CGContextRef c, NSString *s, CTFontRef font, CGFloat x, CGFloat y, CGFloat maxw, CGFloat alpha, CGFloat grey) {
    if (!s.length) return;
    CGColorRef col = CGColorCreateGenericRGB(grey, grey, grey, alpha);
    NSDictionary *attrs = @{(id)kCTFontAttributeName : (__bridge id)font, (id)kCTForegroundColorAttributeName : (__bridge id)col};
    NSAttributedString *as = [[NSAttributedString alloc] initWithString:s attributes:attrs];
    CTLineRef line = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)as);
    NSAttributedString *dots = [[NSAttributedString alloc] initWithString:@"…" attributes:attrs];
    CTLineRef ell = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)dots);
    CTLineRef fit = CTLineCreateTruncatedLine(line, maxw, kCTLineTruncationEnd, ell);
    CGContextSetTextPosition(c, x, y);
    CTLineDraw(fit ?: line, c);
    if (fit) CFRelease(fit);
    CFRelease(ell);
    CFRelease(line);
    CGColorRelease(col);
}

typedef struct {
    size_t w, h;
    CGColorSpaceRef cs;
    CGContextRef canvas; // feedback buffer (trails)
    uint8_t *tmp;        // last frame, while it's warped into the canvas
    CTFontRef title_font, artist_font, brand_font;
} Painter;

/// One frame of the visual into the feedback canvas.
static void paint(Painter *p, Analyzer *a, const Wav *w, long at, float bal, double t) {
    CGContextRef c = p->canvas;
    CGFloat W = p->w, H = p->h, cx = W / 2, cy = H / 2;
    RGB col = mix(DECK_A, DECK_B, bal);
    RGB col2 = mix(col, ACCENT, 0.45f);

    // trails: last frame, zoomed out from the centre and faded toward the background (vImage: fast)
    CGFloat z = 1.018 + 0.03 * a->pulse, rot = 0.0025 * sin(t * 0.21);
    size_t stride = CGBitmapContextGetBytesPerRow(c);
    uint8_t *px = CGBitmapContextGetData(c);
    memcpy(p->tmp, px, stride * p->h);
    vImage_Buffer src = {p->tmp, p->h, p->w, stride}, dst = {px, p->h, p->w, stride};
    CGFloat ca = z * cos(rot), sa = z * sin(rot);
    vImage_AffineTransform m = {(float)ca, (float)sa, (float)-sa, (float)ca, (float)(cx - (ca * cx - sa * cy)), (float)(cy - (sa * cx + ca * cy))};
    Pixel_8888 bg = {11, 9, 9, 255}; // BGRA
    vImageAffineWarp_ARGB8888(&src, &dst, NULL, &m, bg, kvImageBackgroundColorFill);
    // fade: x*0.84 + bg*0.16
    const size_t n = stride * p->h;
    for (size_t i = 0; i < n; i += 4) {
        px[i] = (uint8_t)((px[i] * 215 + 11 * 41) >> 8);
        px[i + 1] = (uint8_t)((px[i + 1] * 215 + 9 * 41) >> 8);
        px[i + 2] = (uint8_t)((px[i + 2] * 215 + 9 * 41) >> 8);
    }

    CGFloat R = H * 0.15 * (1 + 0.16 * a->pulse);

    // oscilloscope across the frame
    CGMutablePathRef scope = CGPathCreateMutable();
    for (int i = 0; i < SCOPE; i++) {
        long k = at - SCOPE + 2 * i;
        float s = (k >= 0 && (size_t)k < w->frames) ? 0.5f * (w->pcm[2 * k] + w->pcm[2 * k + 1]) : 0;
        CGFloat x = W * i / (SCOPE - 1), y = cy + s * H * 0.2;
        if (i == 0) CGPathMoveToPoint(scope, NULL, x, y);
        else CGPathAddLineToPoint(scope, NULL, x, y);
    }
    CGContextSaveGState(c);
    CGColorRef glow2 = CGColorCreateGenericRGB(col2.r, col2.g, col2.b, 0.9);
    CGContextSetShadowWithColor(c, CGSizeZero, H * 0.012, glow2);
    CGContextSetRGBStrokeColor(c, col2.r * 0.6 + 0.4, col2.g * 0.6 + 0.4, col2.b * 0.6 + 0.4, 0.75);
    CGContextSetLineWidth(c, H * 0.0026);
    CGContextSetLineJoin(c, kCGLineJoinRound);
    CGContextAddPath(c, scope);
    CGContextStrokePath(c);
    CGContextRestoreGState(c);
    CGColorRelease(glow2);
    CGPathRelease(scope);

    // inner disc
    CGContextSetRGBFillColor(c, 0.035, 0.035, 0.043, 1);
    CGContextFillEllipseInRect(c, CGRectMake(cx - R * 0.94, cy - R * 0.94, R * 1.88, R * 1.88));
    CGFloat locs[2] = {0, 1};
    CGFloat comps[8] = {col.r, col.g, col.b, 0.10 + 0.35 * a->pulse, col.r, col.g, col.b, 0};
    CGGradientRef g = CGGradientCreateWithColorComponents(p->cs, comps, locs, 2);
    CGContextDrawRadialGradient(c, g, CGPointMake(cx, cy), 0, CGPointMake(cx, cy), R * 0.94, 0);
    CGGradientRelease(g);

    // spectrum ring, mirrored left/right, lows at the top
    CGMutablePathRef bars = CGPathCreateMutable(), caps = CGPathCreateMutable();
    CGFloat L = H * 0.2;
    for (int side = -1; side <= 1; side += 2)
        for (int i = 0; i < BANDS; i++) {
            CGFloat th = M_PI_2 - side * (i + 0.5) / BANDS * M_PI;
            CGFloat dx = cos(th), dy = sin(th);
            CGFloat r1 = R + H * 0.006 + a->bands[i] * L, rp = R + H * 0.012 + a->peaks[i] * L;
            CGPathMoveToPoint(bars, NULL, cx + dx * R, cy + dy * R);
            CGPathAddLineToPoint(bars, NULL, cx + dx * r1, cy + dy * r1);
            CGPathMoveToPoint(caps, NULL, cx + dx * rp, cy + dy * rp);
            CGPathAddLineToPoint(caps, NULL, cx + dx * (rp + H * 0.004), cy + dy * (rp + H * 0.004));
        }
    CGContextSaveGState(c);
    CGColorRef glow = CGColorCreateGenericRGB(col.r, col.g, col.b, 1);
    CGContextSetShadowWithColor(c, CGSizeZero, H * 0.018, glow);
    CGContextSetLineCap(c, kCGLineCapRound);
    CGContextSetLineWidth(c, 2 * M_PI * R / (2 * BANDS) * 0.55);
    CGContextSetRGBStrokeColor(c, col.r, col.g, col.b, 1);
    CGContextAddPath(c, bars);
    CGContextStrokePath(c);
    CGContextSetShadowWithColor(c, CGSizeZero, 0, NULL);
    CGContextSetRGBStrokeColor(c, 1, 1, 1, 0.85);
    CGContextAddPath(c, caps);
    CGContextStrokePath(c);
    CGContextRestoreGState(c);
    CGColorRelease(glow);
    CGPathRelease(bars);
    CGPathRelease(caps);
}

static CTFontRef ui_font(CGFloat size, BOOL bold) {
    CTFontRef f = CTFontCreateUIFontForLanguage(kCTFontUIFontSystem, size, NULL);
    CTFontRef b = bold ? CTFontCreateCopyWithSymbolicTraits(f, 0, NULL, kCTFontBoldTrait, kCTFontBoldTrait) : NULL;
    if (!b) return f;
    CFRelease(f);
    return b;
}

static void painter_init(Painter *p, int width, int height) {
    *p = (Painter){.w = (size_t)width, .h = (size_t)height};
    p->cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    p->canvas = make_ctx(NULL, p->w, p->h, 0, p->cs);
    p->tmp = malloc(CGBitmapContextGetBytesPerRow(p->canvas) * p->h);
    CGContextSetRGBFillColor(p->canvas, 0.035, 0.035, 0.043, 1);
    CGContextFillRect(p->canvas, CGRectMake(0, 0, p->w, p->h));
    p->title_font = ui_font(height * 0.046, YES);
    p->artist_font = ui_font(height * 0.028, NO);
    p->brand_font = ui_font(height * 0.022, YES);
}

static void painter_free(Painter *p) {
    CFRelease(p->title_font);
    CFRelease(p->artist_font);
    CFRelease(p->brand_font);
    CGContextRelease(p->canvas);
    free(p->tmp);
    CGColorSpaceRelease(p->cs);
}

/// The song on air (for `age` seconds already) and the name, kept out of the trails.
static void overlays(Painter *p, CGContextRef o, float bal, NSString *title, NSString *artist, double age) {
    CGFloat W = p->w, H = p->h, x0 = W * 0.045;
    if (title.length || artist.length) {
        RGB col = mix(DECK_A, DECK_B, bal);
        CGFloat a = (CGFloat)fmin(1, age / 0.9), rise = (1 - a) * (1 - a) * H * 0.02;
        CGContextSetRGBFillColor(o, col.r, col.g, col.b, a);
        CGContextFillRect(o, CGRectMake(x0, H * 0.075 + rise, H * 0.004, H * 0.082));
        draw_text(o, title, p->title_font, x0 + H * 0.022, H * 0.118 + rise, W * 0.6, a, 1.0);
        draw_text(o, artist, p->artist_font, x0 + H * 0.022, H * 0.078 + rise, W * 0.6, a * 0.7, 0.85);
    }
    draw_text(o, @"W A D D L E", p->brand_font, x0, H * 0.92, W * 0.3, 0.45, 1.0);
}

static BOOL pump_audio(AVAssetReaderTrackOutput *aout, AVAssetWriterInput *ain, BOOL *done, double *last) {
    CMSampleBufferRef sb = [aout copyNextSampleBuffer];
    if (!sb) {
        *done = YES;
        [ain markAsFinished];
        return YES;
    }
    *last = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sb));
    BOOL ok = [ain appendSampleBuffer:sb];
    CFRelease(sb);
    return ok;
}

// ---- render

/// Render `wav` to `out` (.mp4). balance: per `bal_dt` seconds, 0 = deck 1 on air … 1 = deck 2.
/// cues: the track on air from time t. progress (0..1) and cancel are polled from another thread.
int waddle_viz_render(const char *wav_path, const char *out_path, const float *balance, int nbal, double bal_dt, const WaddleVizCue *cues,
                      int ncues, int width, int height, int fps, volatile double *progress, const volatile int *cancel, char *err, int errlen) {
    @autoreleasepool {
        Wav w = {0};
        const char *we = wav_open(wav_path, &w);
        if (we) { put_err(err, errlen, @(we)); return 1; }
        int rc = 1;
        double dur = (double)w.frames / w.sr;
        long nframes = (long)ceil(dur * fps);

        NSURL *url = [NSURL fileURLWithPath:@(out_path)];
        [[NSFileManager defaultManager] removeItemAtURL:url error:nil];
        NSError *e = nil;
        AVAssetWriter *writer = [AVAssetWriter assetWriterWithURL:url fileType:AVFileTypeMPEG4 error:&e];
        if (!writer) { put_err(err, errlen, e.localizedDescription); munmap(w.map, w.maplen); return 1; }
        NSDictionary *vs = @{
            AVVideoCodecKey : AVVideoCodecTypeH264,
            AVVideoWidthKey : @(width),
            AVVideoHeightKey : @(height),
            AVVideoCompressionPropertiesKey : @{
                AVVideoAverageBitRateKey : @(width * height * 5),
                AVVideoProfileLevelKey : AVVideoProfileLevelH264HighAutoLevel,
                AVVideoMaxKeyFrameIntervalKey : @(fps * 2),
            },
        };
        AVAssetWriterInput *vin = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo outputSettings:vs];
        vin.expectsMediaDataInRealTime = NO;
        AVAssetWriterInputPixelBufferAdaptor *adaptor = [AVAssetWriterInputPixelBufferAdaptor
            assetWriterInputPixelBufferAdaptorWithAssetWriterInput:vin
                                       sourcePixelBufferAttributes:@{
                                           (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA),
                                           (id)kCVPixelBufferWidthKey : @(width),
                                           (id)kCVPixelBufferHeightKey : @(height),
                                           (id)kCVPixelBufferCGBitmapContextCompatibilityKey : @YES,
                                       }];
        AudioChannelLayout layout = {.mChannelLayoutTag = kAudioChannelLayoutTag_Stereo};
        AVAssetWriterInput *ain = [AVAssetWriterInput
            assetWriterInputWithMediaType:AVMediaTypeAudio
                           outputSettings:@{
                               AVFormatIDKey : @(kAudioFormatMPEG4AAC),
                               AVSampleRateKey : @(w.sr <= 48000 ? w.sr : 48000),
                               AVNumberOfChannelsKey : @2,
                               AVEncoderBitRateKey : @256000,
                               AVChannelLayoutKey : [NSData dataWithBytes:&layout length:sizeof layout],
                           }];
        ain.expectsMediaDataInRealTime = NO;
        [writer addInput:vin];
        [writer addInput:ain];

        AVURLAsset *asset = [AVURLAsset URLAssetWithURL:[NSURL fileURLWithPath:@(wav_path)] options:nil];
        AVAssetTrack *atrack = [asset tracksWithMediaType:AVMediaTypeAudio].firstObject;
        AVAssetReader *reader = atrack ? [AVAssetReader assetReaderWithAsset:asset error:&e] : nil;
        AVAssetReaderTrackOutput *aout = nil;
        if (reader) {
            aout = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:atrack
                                                              outputSettings:@{
                                                                  AVFormatIDKey : @(kAudioFormatLinearPCM),
                                                                  AVLinearPCMBitDepthKey : @32,
                                                                  AVLinearPCMIsFloatKey : @YES,
                                                                  AVLinearPCMIsNonInterleaved : @NO,
                                                                  AVLinearPCMIsBigEndianKey : @NO,
                                                              }];
            [reader addOutput:aout];
        }
        if (!reader || ![reader startReading]) {
            put_err(err, errlen, @"couldn't read the recording's audio");
            munmap(w.map, w.maplen);
            return 1;
        }
        if (![writer startWriting]) {
            put_err(err, errlen, writer.error.localizedDescription ?: @"couldn't start writing the video");
            munmap(w.map, w.maplen);
            return 1;
        }
        [writer startSessionAtSourceTime:kCMTimeZero];

        Painter p;
        painter_init(&p, width, height);
        NSMutableArray<NSString *> *titles = [NSMutableArray array], *artists = [NSMutableArray array];
        for (int i = 0; i < ncues; i++) {
            [titles addObject:cues[i].title ? @(cues[i].title) : @""];
            [artists addObject:cues[i].artist ? @(cues[i].artist) : @""];
        }

        Analyzer *an = malloc(sizeof(Analyzer));
        analyzer_init(an, w.sr);
        float bal_s = nbal ? balance[0] : 0;
        BOOL audio_done = NO;
        double audio_t = 0;
        NSString *fail = nil;

        for (long f = 0; f < nframes && !fail; f++) {
            @autoreleasepool {
                if (cancel && *cancel) { fail = @"cancelled"; break; }
                double t = (double)f / fps;
                // keep the audio ~1 s ahead of the picture
                while (!audio_done && audio_t < t + 1.0 && ain.readyForMoreMediaData)
                    if (!pump_audio(aout, ain, &audio_done, &audio_t)) { fail = writer.error.localizedDescription ?: @"couldn't write the audio"; break; }
                if (fail) break;
                while (!vin.readyForMoreMediaData) {
                    if (writer.status == AVAssetWriterStatusFailed) { fail = writer.error.localizedDescription ?: @"the video writer failed"; break; }
                    if (!audio_done && ain.readyForMoreMediaData) pump_audio(aout, ain, &audio_done, &audio_t);
                    else usleep(300);
                }
                if (fail) break;

                int bi = nbal ? (int)fmin(nbal - 1, fmax(0, t / bal_dt)) : 0;
                float target = nbal ? balance[bi] : 0;
                bal_s += (target - bal_s) * 0.06f;
                long at = (long)(t * w.sr);
                analyze(an, &w, at);
                paint(&p, an, &w, at, bal_s, t);

                CVPixelBufferRef px = NULL;
                if (CVPixelBufferPoolCreatePixelBuffer(NULL, adaptor.pixelBufferPool, &px) != kCVReturnSuccess || !px) {
                    fail = @"out of video buffers";
                    break;
                }
                CVPixelBufferLockBaseAddress(px, 0);
                uint8_t *dst = CVPixelBufferGetBaseAddress(px);
                size_t ds = CVPixelBufferGetBytesPerRow(px), ss = CGBitmapContextGetBytesPerRow(p.canvas);
                const uint8_t *src = CGBitmapContextGetData(p.canvas);
                for (size_t y = 0; y < p.h; y++) memcpy(dst + y * ds, src + y * ss, p.w * 4);
                CGContextRef o = make_ctx(dst, p.w, p.h, ds, p.cs);

                int ci = -1;
                for (int i = 0; i < ncues; i++)
                    if (cues[i].t <= t) ci = i;
                overlays(&p, o, bal_s, ci < 0 ? nil : titles[ci], ci < 0 ? nil : artists[ci], ci < 0 ? 0 : t - cues[ci].t);
                CGFloat W = p.w, H = p.h;
                RGB col = mix(DECK_A, DECK_B, bal_s);
                CGContextSetRGBFillColor(o, 1, 1, 1, 0.08);
                CGContextFillRect(o, CGRectMake(0, 0, W, H * 0.004));
                CGContextSetRGBFillColor(o, col.r, col.g, col.b, 0.8);
                CGContextFillRect(o, CGRectMake(0, 0, W * t / dur, H * 0.004));
                CGContextRelease(o);
                CVPixelBufferUnlockBaseAddress(px, 0);

                if (![adaptor appendPixelBuffer:px withPresentationTime:CMTimeMake(f, fps)])
                    fail = writer.error.localizedDescription ?: @"couldn't write the video";
                CVPixelBufferRelease(px);
                if (progress) *progress = (double)(f + 1) / nframes;
            }
        }

        if (!fail) {
            [vin markAsFinished];
            while (!audio_done) {
                if (writer.status == AVAssetWriterStatusFailed) { fail = writer.error.localizedDescription ?: @"the video writer failed"; break; }
                if (ain.readyForMoreMediaData) pump_audio(aout, ain, &audio_done, &audio_t);
                else usleep(300);
            }
        }
        if (fail) {
            [reader cancelReading];
            [writer cancelWriting];
            [[NSFileManager defaultManager] removeItemAtURL:url error:nil];
            put_err(err, errlen, fail);
        } else {
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);
            [writer finishWritingWithCompletionHandler:^{
                dispatch_semaphore_signal(sem);
            }];
            dispatch_semaphore_wait(sem, DISPATCH_TIME_FOREVER);
            if (writer.status == AVAssetWriterStatusCompleted) rc = 0;
            else put_err(err, errlen, writer.error.localizedDescription ?: @"couldn't finish the video");
        }

        vDSP_destroy_fftsetup(an->setup);
        free(an);
        painter_free(&p);
        munmap(w.map, w.maplen);
        return rc;
    }
}

// ---- live: the same picture, frame by frame, for streaming

typedef struct {
    Painter p;
    Analyzer a;
    Wav w;
    CGContextRef out;
    float bal;
    double title_at;
    long frame;
    int fps;
    void *title, *artist; // NSString, retained
} Live;

void *waddle_viz_live_new(int width, int height, int fps, int sr) {
    @autoreleasepool {
        Live *l = calloc(1, sizeof *l);
        painter_init(&l->p, width, height);
        analyzer_init(&l->a, sr);
        l->w.sr = sr;
        l->fps = fps;
        return l;
    }
}

/// Draw the next frame into `out` (BGRA, width*4 bytes a row). pcm: `frames` stereo frames around
/// this moment. title/artist: the song on air, NULL for none.
void waddle_viz_live_frame(void *h, const float *pcm, int frames, float balance, const char *title, const char *artist, uint8_t *out) {
    @autoreleasepool {
        Live *l = h;
        Painter *p = &l->p;
        double t = (double)l->frame++ / l->fps;
        l->w.pcm = pcm;
        l->w.frames = (size_t)frames;
        l->bal += (balance - l->bal) * 0.06f;
        analyze(&l->a, &l->w, frames / 2);
        paint(p, &l->a, &l->w, frames / 2, l->bal, t);

        size_t ss = CGBitmapContextGetBytesPerRow(p->canvas);
        const uint8_t *src = CGBitmapContextGetData(p->canvas);
        for (size_t y = 0; y < p->h; y++) memcpy(out + y * p->w * 4, src + y * ss, p->w * 4);
        NSString *ti = title ? @(title) : nil, *ar = artist ? @(artist) : nil;
        NSString *ti0 = (__bridge NSString *)l->title, *ar0 = (__bridge NSString *)l->artist;
        if (!(ti == ti0 || [ti isEqualToString:ti0]) || !(ar == ar0 || [ar isEqualToString:ar0])) {
            if (l->title) CFRelease(l->title);
            if (l->artist) CFRelease(l->artist);
            l->title = ti ? (void *)CFBridgingRetain(ti) : NULL;
            l->artist = ar ? (void *)CFBridgingRetain(ar) : NULL;
            l->title_at = t;
        }
        CGContextRef o = make_ctx(out, p->w, p->h, p->w * 4, p->cs);
        overlays(p, o, l->bal, ti, ar, t - l->title_at);
        CGContextRelease(o);
    }
}

void waddle_viz_live_free(void *h) {
    Live *l = h;
    if (l->title) CFRelease(l->title);
    if (l->artist) CFRelease(l->artist);
    vDSP_destroy_fftsetup(l->a.setup);
    painter_free(&l->p);
    free(l);
}
