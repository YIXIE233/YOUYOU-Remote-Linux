// Pure worker decisions, without a peer, decoder or real-time waits.
#undef NDEBUG
#include "super_screen_state.hpp"
#include <cassert>
#include <cstdio>
#include <string_view>

using namespace uu;
using Action = SuperScreenExit::PostAction;
using Result = ExitResult;

static void screens() {
    const Json list=Json::array({{{"id",0},{"type",0}},{{"id",4},{"type",1}},{{"id",9},{"type",2}}});
    const Json update={{"screen",-1},{"omitted",true},{"screens",list}};
    assert(currentScreen(update,false)==0);
    assert(!needsSuperScreenQuit(screenType(list,0),{}));
    assert(!needsSuperScreenQuit(screenType(list,4),{}));
    assert(needsSuperScreenQuit(screenType(list,9),{}));
    // The cached ID 9 disappeared or was reused for an ordinary display.
    const Json physical=Json::array({{{"id",9},{"type",0}}});
    assert(!needsSuperScreenQuit(screenType(physical,9),{}));
    assert(!needsSuperScreenQuit(screenType(physical,-1),{}));
    const Json omitted={{"screen",-1},{"omitted",true},{"screens",physical}};
    assert(currentScreen(omitted,false)==-1 && currentScreen(omitted,true)==0);
    for(int target:{-1,7,9}) {
        const PendingScreen enter{3,8000,target,ScreenAction::EnterSuper};
        assert(needsSuperScreenQuit(0,enter));
        assert(!enter.arrived(target,0) && !enter.arrived(-1,-1));
        assert(enter.arrived(9,2));
    }
    const PendingScreen select{4,8000,0,ScreenAction::QuitSuper};
    assert(!needsSuperScreenQuit(0,select));
    assert(needsSuperScreenQuit(2,select));
    assert(select.arrived(0,0) && !select.arrived(0,2));
}

static void recovery() {
    const SuperScreenExit start{8,3,1500,Action::Disconnect,true,"pc"};
    auto exit=start;
    assert(std::string_view(exitRecoveryNotice(Result::Unavailable))=="电脑屏幕恢复未确认，请检查电脑显示");
    assert(exit.screens(3,2)==Result::Waiting && exit.screens(3,-1)==Result::Waiting);
    assert(exit.screens(3,0)==Result::Confirmed);
    assert(std::string_view(exitRecoveryNotice(Result::Confirmed)).empty());

    exit=start;
    assert(exit.ack(3,8,false)==Result::Waiting && exit.acknowledged);
    assert(exit.tick(1499)==Result::Waiting);
    assert(exit.screens(3,0)==Result::Confirmed);
    exit=start;
    assert(exit.ack(3,8,false)==Result::Waiting);
    assert(exit.tick(1500)==Result::AckNoScreens);
    assert(std::string_view(exitRecoveryNotice(Result::AckNoScreens))=="电脑屏幕恢复未确认，请检查电脑显示");

    exit=start;
    assert(exit.ack(3,8,true)==Result::Failed);
    assert(std::string_view(exitRecoveryNotice(Result::Failed))=="电脑屏幕恢复失败，请检查电脑显示");
    exit=start;
    exit.repeat(Action::Disconnect);
    assert(exit.postAction==Action::Disconnect && exit.deadline==1500 && exit.requestId==8);
    exit.repeat(Action::Logout);
    exit.repeat(Action::Disconnect);
    assert(exit.postAction==Action::Logout && exit.restoreSound && exit.restoreSoundDeviceId=="pc");
    assert(exit.ack(3,7,true)==Result::Waiting && !exit.acknowledged);
    ++exit.generation;
    assert(exit.ack(3,8,true)==Result::Waiting && exit.ack(3,8,false)==Result::Waiting);
    assert(!exit.acknowledged && exit.screens(3,0)==Result::Waiting);
    assert(exit.tick(1499)==Result::Waiting && exit.tick(1500)==Result::Timeout);
    assert(std::string_view(exitRecoveryNotice(Result::Timeout))=="电脑屏幕恢复未确认，请检查电脑显示");
}

static void autoEnter() {
    AutoSuperScreen pref;
    assert(!pref.shouldEnter(false,true,0));
    pref={true};
    assert(!pref.shouldEnter(true,true,0) && !pref.shouldEnter(false,true,1));
    assert(!pref.shouldEnter(false,false,0) && !pref.shouldEnter(false,true,-1));
    assert(!pref.attempted && pref.shouldEnter(false,true,0));
    assert(!pref.shouldEnter(false,true,0));
    pref={true};
    assert(!pref.shouldEnter(false,true,2) && pref.attempted);
    assert(!pref.shouldEnter(false,true,0));
    pref={true};
    pref.userExited=true;
    assert(!pref.shouldEnter(false,true,0) && !pref.attempted);
}

int main() {
    screens();
    recovery();
    autoEnter();
    std::puts("exit_recovery_test ok");
}
