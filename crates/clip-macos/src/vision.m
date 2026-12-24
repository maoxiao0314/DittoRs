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

static NSArray<NSString *> *preferred_languages(void) {
    static NSArray<NSString *> *cached = nil;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        VNRecognizeTextRequest *request = [VNRecognizeTextRequest new];
        request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
        NSArray<NSString *> *supported = languages(request);
        NSMutableArray<NSString *> *picked = [NSMutableArray array];
        for (NSString *locale in @[@"en-US", @"zh-Hans", @"zh-Hant"]) {
            if ([supported containsObject:locale]) [picked addObject:locale];
        }
        cached = [picked copy];
    });
    return cached;
}

void *dittors_vision_read(const uint8_t *pixels, uint32_t width, uint32_t height) {
    @autoreleasepool {
        NSArray<NSString *> *preferred = preferred_languages();
        if (!preferred.count) return NULL;
        // Vision may retain the provider beyond performRequests:. Never expose
        // borrowed Rust storage to a retained CGImage.
        CFDataRef data = CFDataCreate(NULL, pixels, (CFIndex)width * height * 4);
        if (!data) return NULL;
        CGDataProviderRef provider = CGDataProviderCreateWithCFData(data);
        CFRelease(data);
        if (!provider) return NULL;
        CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
        CGImageRef image = CGImageCreate(width, height, 8, 32, width * 4, space,
            kCGImageAlphaLast | kCGBitmapByteOrder32Big, provider, NULL, false, kCGRenderingIntentDefault);
        CGDataProviderRelease(provider);
        CGColorSpaceRelease(space);
        if (!image) return NULL;
        @try {
            VNRecognizeTextRequest *request = [VNRecognizeTextRequest new];
            request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
            request.recognitionLanguages = preferred;
            if ([request respondsToSelector:@selector(setAutomaticallyDetectsLanguage:)])
                request.automaticallyDetectsLanguage = YES;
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
bool dittors_vision_fixture(uint8_t *pixels, uint32_t width, uint32_t height) {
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
        NSAttributedString *text = [[NSAttributedString alloc] initWithString:@"HELLO WORLD" attributes:attributes];
        CTLineRef line = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)text);
        CGContextSetTextPosition(context, 64, 64);
        CTLineDraw(line, context);
        CFRelease(line);
        CFRelease(font);
        CGContextRelease(context);
        return true;
    }
}
