#pragma once
#include "protocol.hpp"
#include <optional>

namespace uu {
// Only the latest list describes the current display. The drawer also remembers
// an old super-screen ID so it can offer to recreate that display.
inline int screenType(const Json &screens,int id) {
    if(id>=0)for(const auto &s:screens)
        if(s.value("id",-1)==id)return s.value("type",0);
    return -1;
}

inline int currentScreen(const Json &data,bool selectedZero) {
    const int id=data.at("screen").get<int>();
    if(id<0 && data.value("omitted",false) &&
       (selectedZero || screenType(data.at("screens"),0)>=0))return 0;
    return id;
}

enum class ScreenAction { Select, QuitSuper, EnterSuper };
struct PendingScreen {
    uint64_t id;
    int64_t deadline;
    int target;
    ScreenAction action;

    bool arrived(int current,int type) const {
        // Enter may create a new ID, even if the old one was known.
        return action==ScreenAction::EnterSuper ? type==2 : current==target && type!=2;
    }
};

inline bool needsSuperScreenQuit(int type,const std::optional<PendingScreen> &pending) {
    return type==2 || (pending && pending->action==ScreenAction::EnterSuper);
}

struct AutoSuperScreen {
    bool enabled=false, attempted=false, userExited=false;

    bool pending(bool dedicated) const {
        return enabled && !dedicated && !attempted && !userExited;
    }
    bool shouldEnter(bool dedicated,bool channelOpen,int type) {
        if(!pending(dedicated) || !channelOpen || type<0 || type==1)return false;
        attempted=true;
        return type!=2;
    }
};

enum class ExitResult { Waiting, NoSuperScreen, Confirmed, Failed, Timeout, AckNoScreens, Unavailable };
inline const char *exitRecoveryNotice(ExitResult result) {
    switch(result) {
    case ExitResult::Failed: return "电脑屏幕恢复失败，请检查电脑显示";
    case ExitResult::Timeout:
    case ExitResult::AckNoScreens:
    case ExitResult::Unavailable: return "电脑屏幕恢复未确认，请检查电脑显示";
    default: return "";
    }
}

struct SuperScreenExit {
    enum class PostAction { Disconnect, Logout };
    uint64_t requestId,generation;
    int64_t deadline;
    PostAction postAction;
    bool restoreSound;
    std::string restoreSoundDeviceId;
    bool acknowledged=false;

    void repeat(PostAction action) {
        if(action==PostAction::Logout)postAction=action;
    }
    ExitResult ack(uint64_t gen,uint64_t id,bool error) {
        if(gen!=generation || id!=requestId)return ExitResult::Waiting;
        if(error)return ExitResult::Failed;
        acknowledged=true;
        return ExitResult::Waiting;
    }
    ExitResult screens(uint64_t gen,int type) const {
        return gen==generation && type>=0 && type!=2 ? ExitResult::Confirmed : ExitResult::Waiting;
    }
    ExitResult tick(int64_t now) const {
        if(now<deadline)return ExitResult::Waiting;
        return acknowledged ? ExitResult::AckNoScreens : ExitResult::Timeout;
    }
};
} // namespace uu
