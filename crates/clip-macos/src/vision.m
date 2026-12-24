#import <CoreText/CoreText.h>
#import <Vision/Vision.h>

static NSArray<NSString *> *languages(VNRecognizeTextRequest *request) {
    if (@available(macOS 12.0, *)) {
        return [request supportedRecognitionLanguagesAndReturnError:NULL];
    }
    return [VNRecognizeTextRequest supportedRecognitionLanguagesForTextRecognitionLevel:request.recognitionLevel
                                                                              revision:request.revision
                                                                                 error:NULL];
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

void *dittors_vision_read(const uint8_t *pixels, uint32_t width, uint32_t height) {
    @autoreleasepool {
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
            request.usesCPUOnly = YES;
            NSArray *supported = languages(request);
            NSMutableArray *preferred = [NSMutableArray array];
            for (NSString *locale in @[@"en-US", @"zh-Hans", @"zh-Hant"]) {
                if ([supported containsObject:locale]) [preferred addObject:locale];
            }
            if (!preferred.count) return NULL;
            request.recognitionLanguages = preferred;
            if (@available(macOS 13.0, *)) request.automaticallyDetectsLanguage = YES;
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
