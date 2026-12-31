#import <CoreText/CoreText.h>
#import <Vision/Vision.h>

static NSArray<NSString *> *languages(VNRecognizeTextRequest *request) {
    if (![request respondsToSelector:@selector(supportedRecognitionLanguagesAndReturnError:)]) return nil;
    return [request supportedRecognitionLanguagesAndReturnError:NULL];
}

// Both entry points transfer one retained NSString to Rust. No NSError text
// crosses the bridge, since recognition diagnostics can contain user content.
void *dittors_vision_languages(void) {
    @autoreleasepool {
        @try {
            VNRecognizeTextRequest *request = [VNRecognizeTextRequest new];
            request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
            return (__bridge_retained void *)[languages(request) componentsJoinedByString:@"\n"];
        } @catch (NSException *exception) {
            return NULL;
        }
    }
}

void *dittors_vision_read(const uint8_t *pixels, uint32_t width, uint32_t height,
                          const void *languages, bool automatic) {
    @autoreleasepool {
        // Vision may retain its input. Copy packed Gray8 before Rust drops the tile.
        CFDataRef data = CFDataCreate(NULL, pixels, (CFIndex)width * height);
        if (!data) return NULL;
        CGDataProviderRef provider = CGDataProviderCreateWithCFData(data);
        CFRelease(data);
        if (!provider) return NULL;
        CGColorSpaceRef space = CGColorSpaceCreateDeviceGray();
        if (!space) { CGDataProviderRelease(provider); return NULL; }
        CGImageRef image = CGImageCreate(width, height, 8, 8, width, space,
            (CGBitmapInfo)kCGImageAlphaNone, provider, NULL, false, kCGRenderingIntentDefault);
        CGDataProviderRelease(provider);
        CGColorSpaceRelease(space);
        if (!image) return NULL;
        @try {
            VNRecognizeTextRequest *request = [VNRecognizeTextRequest new];
            request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
            request.recognitionLanguages = (__bridge NSArray<NSString *> *)languages;
            if ([request respondsToSelector:@selector(setAutomaticallyDetectsLanguage:)])
                request.automaticallyDetectsLanguage = automatic;
            VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCGImage:image options:@{}];
            if (![handler performRequests:@[request] error:NULL]) return NULL;
            NSMutableArray *lines = [NSMutableArray array];
            for (VNRecognizedTextObservation *observation in request.results) {
                NSString *line = [observation topCandidates:1].firstObject.string;
                if (line.length) [lines addObject:line];
            }
            return (__bridge_retained void *)[lines componentsJoinedByString:@"\n"];
        } @catch (NSException *exception) {
            return NULL;
        } @finally {
            CGImageRelease(image);
        }
    }
}

// Produce deterministic high-contrast test pixels without an NSApplication or a display.
bool dittors_vision_fixture(uint8_t *pixels, uint32_t width, uint32_t height, bool footer) {
    @autoreleasepool {
        CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
        CGContextRef context = CGBitmapContextCreate(pixels, width, height, 8, width * 4, space,
            kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big);
        CGColorSpaceRelease(space);
        if (!context) return false;
        CGContextSetRGBFillColor(context, 1, 1, 1, 1);
        CGContextFillRect(context, CGRectMake(0, 0, width, height));
        CTFontRef font = CTFontCreateWithName(CFSTR("Helvetica"), 92, NULL);
        NSDictionary *attributes = @{(__bridge NSString *)kCTFontAttributeName: (__bridge id)font};
        NSString *label = footer ? @"SECOND LINE" : @"HELLO WORLD";
        NSAttributedString *text = [[NSAttributedString alloc] initWithString:label attributes:attributes];
        CTLineRef line = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)text);
        CGContextSetTextPosition(context, 64, 64);
        CTLineDraw(line, context);
        CFRelease(line);
        CFRelease(font);
        CGContextRelease(context);
        return true;
    }
}
