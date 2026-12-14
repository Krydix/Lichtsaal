// Run yt-dlp's synchronous solver in a fresh JavaScriptCore context. No
// Objective-C objects, file access or networking APIs are exposed to scripts.
#import <Foundation/Foundation.h>
#import <JavaScriptCore/JavaScriptCore.h>
#include <unistd.h>

int main(void) {
    @autoreleasepool {
        alarm(12);
        NSData *bytes = [NSFileHandle.fileHandleWithStandardInput readDataOfLength:16 * 1024 * 1024 + 1];
        if (!bytes.length || bytes.length > 16 * 1024 * 1024) return 1;
        NSString *script = [[NSString alloc] initWithData:bytes encoding:NSUTF8StringEncoding];
        if (!script) return 1;
        JSContext *context = [JSContext new];
        [context evaluateScript:@"globalThis.console = {log: value => { globalThis.output = value; }}"];
        [context evaluateScript:script];
        if (context.exception || !context[@"output"].isString) return 1;
        NSData *result = [context[@"output"].toString dataUsingEncoding:NSUTF8StringEncoding];
        if (!result.length || result.length > 16 * 1024 * 1024) return 1;
        [NSFileHandle.fileHandleWithStandardOutput writeData:result];
        return 0;
    }
}
