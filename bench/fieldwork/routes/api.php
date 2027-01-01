<?php

use App\Http\Controllers\ChargeController;
use App\Http\Controllers\NoteController;
use App\Http\Controllers\TokenController;
use App\Http\Controllers\WorkOrderController;
use App\Http\Controllers\WorkOrderStateController;
use Illuminate\Support\Facades\Route;

Route::prefix('v1')->group(function () {
    Route::post('auth/token', TokenController::class);

    Route::middleware(['auth:sanctum'])->group(function () {
        Route::apiResource('work-orders', WorkOrderController::class)->parameters(['work-orders' => 'workOrder']);
        Route::apiResource('work-orders.notes', NoteController::class)->only(['index', 'store'])->parameters(['work-orders' => 'workOrder']);

        Route::controller(WorkOrderStateController::class)->prefix('work-orders/{workOrder}')->group(function () {
            Route::post('start', 'start');
            Route::post('finish', 'finish');
            Route::post('void', 'void');
        });

        Route::get('charges', [ChargeController::class, 'index']);
        Route::post('work-orders/{workOrder}/charges', [ChargeController::class, 'store']);
    });
});
